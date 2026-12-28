//! AMD FidelityFX Super Resolution 1 (FSR 1, RendererFsr.cs): EASU (edge adaptive upscale) then RCAS (robust contrast
//! adaptive sharpening). The official headers fsr/ffx_a.h and fsr/ffx_fsr1.h (v1.20210629,
//! github.com/GPUOpen-Effects/FidelityFX-FSR) are embedded unchanged and compiled with the 32-bit float path. MIT licence:
//!   Copyright (c) 2021 Advanced Micro Devices, Inc. All rights reserved.
//!   Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
//!   documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
//!   rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to
//!   permit persons to whom the Software is furnished to do so, subject to the following conditions: The above copyright
//!   notice and this permission notice shall be included in all copies or substantial portions of the Software. THE
//!   SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED. (Full text in NOTICE.)

use super::*;
use crate::util::half;

pub struct Fsr {
    easu: Ps,
    rcas: Ps,
    cb: ID3D11Buffer,
    /// RCAS reads neighbours of the EASU result, so EASU goes to an intermediate texture at output size
    tex: Slot,
    size: (i32, i32),
}

impl Core {
    /// The passes, and the intermediate texture at w x h
    pub(super) fn fsr_init(&mut self, w: i32, h: i32) -> anyhow::Result<()> {
        if self.fsr.is_none() {
            let src = [
                "#define A_GPU 1\n#define A_HLSL 1\n#define FSR_EASU_F 1\n#define FSR_RCAS_F 1\n",
                include_str!("../../../../fsr/ffx_a.h"),
                "\n",
                include_str!("../../../../fsr/ffx_fsr1.h"),
                "\n",
                include_str!("../shaders/fsr_glue.hlsl"),
            ]
            .concat();
            self.fsr = Some(Fsr {
                easu: ps_shader(&self.dev, &src, "PSEasu")?,
                rcas: ps_shader(&self.dev, &src, "PSRcas")?,
                cb: constants(&self.dev, 96)?,
                tex: Slot::default(),
                size: (0, 0),
            });
        }
        let f = self.fsr.as_mut().unwrap();
        if f.size != (w, h) {
            f.tex = Slot::default();
            f.tex = slot(&self.dev, RGB_FORMAT, w, h)?;
            f.size = (w, h);
        }
        Ok(())
    }

    /// Where the pass before rcas() draws
    pub(super) fn fsr_target(&self) -> Rtv {
        self.fsr.as_ref().unwrap().tex.rtv.clone().unwrap()
    }

    /// src (rw x rh RGB) upscaled into an area of the target
    pub(super) fn fsr(&mut self, target: &Rtv, a: Area, src: &Srv) -> anyhow::Result<()> {
        self.fsr_init(a.w, a.h)?;
        let f = self.fsr.as_ref().unwrap();
        // FsrEasuCon from ffx_fsr1.h, computed here (viewport = whole source)
        let (iw, ih, w, h) = (self.rw as f32, self.rh as f32, a.w as f32, a.h as f32);
        let (rx, ry) = (1.0 / iw, 1.0 / ih);
        let mut c = [0u32; 24];
        let easu = [
            iw / w, ih / h, 0.5 * iw / w - 0.5, 0.5 * ih / h - 0.5, rx, ry, rx, -ry, -rx, 2.0 * ry, rx, 2.0 * ry, 0.0, 4.0 * ry,
        ];
        for (c, v) in c.iter_mut().zip(easu) {
            *c = v.to_bits();
        }
        c[22] = (self.rw - 1) as u32;
        c[23] = (self.rh - 1) as u32;
        self.update(&f.cb, &c);
        let samplers = [Some(self.linear.clone())];
        self.pass(&self.fsr_target(), Area::full(a.w, a.h), &f.easu, &[Some(src.clone())], &samplers, Some(&f.cb));
        self.rcas(target, a);
        Ok(())
    }

    /// RCAS from the intermediate texture (already filled) into an area of the target, strength = Controls::sharpness
    pub(super) fn rcas(&self, target: &Rtv, a: Area) {
        let f = self.fsr.as_ref().unwrap();
        let sharp = 2f32.powf(-self.ctl.sharpness.get().max(0.0));
        let hs = half(sharp) as u32;
        let mut c = [0u32; 24];
        c[16] = sharp.to_bits();
        c[17] = hs | hs << 16;
        c[20..].copy_from_slice(&[a.x as u32, a.y as u32, (a.w - 1) as u32, (a.h - 1) as u32]);
        self.update(&f.cb, &c);
        self.pass(target, a, &f.rcas, &[f.tex.srv.clone()], &[Some(self.linear.clone())], Some(&f.cb));
    }
}
