//! Scaler 4 (RendererCnn.cs): a small learned 2x upscaler (FSRCNN-style, own weights trained on CC0 photos and synthetic
//! text, see tools/srtrain). It runs on luma only: conv5x5 1->D, M x conv3x3 D->D (PReLU), a residual from the first
//! layer, conv3x3 D->4 (the four sub-pixels of each source pixel). The picture itself is Catmull-Rom bicubic RGB plus that
//! learned luma detail, so colour comes from the conventional upscale and the network only adds edges and texture.
//! Features are fp16, D/4 RGBA16F textures per layer; the last pass writes straight into the target (10-bit) and may be
//! followed by RCAS. Only an exact 2x fits the network; any other output size falls back to FSR 1.

use super::*;
use anyhow::ensure;

static WEIGHTS: &[u8] = include_bytes!("../../../../cnn/cnn.weights");

#[derive(Default)]
pub struct Cnn {
    /// Self-test only: weights used instead of the shipped ones (set before the first AI 2x pass)
    pub blob: Option<Vec<u8>>,
    net: Option<Net>,
    /// F0 (kept for the residual), A and B, G textures each, then the sub-pixel texture
    tex: Vec<Slot>,
    size: (i32, i32),
}

struct Net {
    /// textures per feature set (D / 4)
    g: usize,
    /// first, middle, last, output
    ps: [Ps; 4],
    /// one constant buffer per layer: first, M middle layers, last
    cb: Vec<ID3D11Buffer>,
}

fn hlsl(d: usize, g: usize) -> String {
    let each = |f: &dyn Fn(usize) -> String| (0..g).map(f).collect::<String>();
    let out = each(&|k| format!("float4 o{k} : SV_Target{k}; "));
    let fill = each(&|k| format!("o.o{k} = a[{k}]; "));
    format!(
        "#define D {d}\n#define G {g}\n{}struct O {{ {out}}};\n{}",
        include_str!("../shaders/cnn_head.hlsl"),
        include_str!("../shaders/cnn_passes.hlsl").replace("$FILL", &fill)
    )
}

impl Core {
    fn cnn_init(&mut self) -> anyhow::Result<()> {
        if self.cnn.net.is_none() {
            // weights blob: int32 D, int32 M, then float4 constants per layer (layer 0, M middle layers, last), see
            // tools/srtrain/export.py
            let b = self.cnn.blob.as_deref().unwrap_or(WEIGHTS);
            ensure!(b.len() > 8, "cnn.weights does not match");
            let int = |at: usize| i32::from_le_bytes(b[at..at + 4].try_into().unwrap()).clamp(0, 1024) as usize;
            let (d, m, g) = (int(0), int(4), int(0) / 4);
            let mut n = vec![27 * g];
            n.extend(std::iter::repeat_n(9 * g * d + 2 * g, m));
            n.push(36 * g + 1);
            ensure!(
                d.is_multiple_of(4) && (1..=4).contains(&g) && n.iter().all(|n| *n <= 1024) && b.len() == 8 + n.iter().sum::<usize>() * 16,
                "cnn.weights does not match"
            );
            let mut rest = &b[8..];
            let mut cb = Vec::new();
            for n in n {
                let (layer, r) = rest.split_at(n * 16);
                rest = r;
                let desc = D3D11_BUFFER_DESC {
                    ByteWidth: layer.len() as u32,
                    BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                    Usage: D3D11_USAGE_IMMUTABLE,
                    ..Default::default()
                };
                cb.push(buffer(&self.dev, desc, Some(layer))?);
            }
            let src = hlsl(d, g);
            let ps = |e| ps_shader(&self.dev, &src, e);
            self.cnn.net = Some(Net { g, ps: [ps("PS0")?, ps("PSMid")?, ps("PSLast")?, ps("PSOut")?], cb });
        }
        if self.cnn.size != (self.rw, self.rh) {
            let count = 3 * self.cnn.net.as_ref().unwrap().g + 1;
            self.cnn.tex.clear();
            for _ in 0..count {
                self.cnn.tex.push(slot(&self.dev, DXGI_FORMAT_R16G16B16A16_FLOAT, self.rw, self.rh)?);
            }
            self.cnn.size = (self.rw, self.rh);
        }
        Ok(())
    }

    /// src (rw x rh RGB) upscaled 2x into an area of the target
    pub(super) fn cnn(&mut self, target: &Rtv, a: Area, src: &Srv) -> anyhow::Result<()> {
        if a.w != 2 * self.rw || a.h != 2 * self.rh {
            return self.fsr(target, a, src);
        }
        self.cnn_init()?;
        let sharpen = self.ctl.cnn_sharpen.load(Acquire);
        if sharpen {
            self.fsr_init(a.w, a.h)?;
        }
        let net = self.cnn.net.as_ref().unwrap();
        let (g, tex, middle) = (net.g, &self.cnn.tex, net.cb.len() - 2);
        let set = |k: usize| tex[k * g..(k + 1) * g].iter().map(|s| s.rtv.clone()).collect::<Vec<_>>();
        // [t0 RGB, t1..t4 features of set k, t9..t12 F0, t13 sub-pixels]
        let inputs = |k: usize, sub: bool| {
            let mut i: [Option<Srv>; 14] = Default::default();
            i[0] = Some(src.clone());
            for t in 0..g {
                i[1 + t] = tex[k * g + t].srv.clone();
                i[9 + t] = tex[t].srv.clone();
            }
            if sub {
                i[13] = tex[3 * g].srv.clone();
            }
            i
        };
        let small = Area::full(self.rw, self.rh);
        let run = |t: &[Option<Rtv>], a: Area, ps: &Ps, i: &[Option<Srv>], layer: usize| {
            self.targets(t);
            self.triangle(a, ps, i, &[], Some(&net.cb[layer]));
            self.targets(&[None, None, None, None]);
        };
        // RGB -> F0 -> A -> B -> A ..., then (last set + F0) -> sub-pixels -> picture
        run(&set(0), small, &net.ps[0], &[Some(src.clone())], 0);
        let mut last = 0;
        for m in 0..middle {
            let to = 1 + (m & 1);
            run(&set(to), small, &net.ps[1], &inputs(last, false), 1 + m);
            last = to;
        }
        run(&[tex[3 * g].rtv.clone()], small, &net.ps[2], &inputs(last, false), 1 + middle);
        if sharpen {
            run(&[Some(self.fsr_target())], Area::full(a.w, a.h), &net.ps[3], &inputs(0, true), 1 + middle);
            self.rcas(target, a);
        } else {
            run(&[Some(target.clone())], a, &net.ps[3], &inputs(0, true), 1 + middle);
        }
        Ok(())
    }
}
