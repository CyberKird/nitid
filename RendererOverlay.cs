using System.Drawing.Imaging;
using System.Drawing.Text;
using Vortice.D3DCompiler;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;

// Stats and status text drawn into the swap chain itself. The old overlay was a separate window on top of the game, and any
// window on top makes Windows compose the picture: no independent flip, so no FreeSync, and 120 fps on a fixed 144 Hz
// judders (measured with PresentMon). The text is rasterised with GDI+ only when it changes (about once a second) and drawn
// as one small alpha-blended quad.
sealed partial class Renderer
{
    const string OverlayHlsl = @"
Texture2D T : register(t0); SamplerState S : register(s0);
struct V { float4 p : SV_Position; float2 t : TEXCOORD0; };
float4 PSOver(V i) : SV_Target { return T.SampleLevel(S, i.t, 0); }";

    readonly object overlayGate = new();
    byte[]? overlayPixels; int overlayW, overlayH; bool overlayDirty;
    ID3D11Texture2D? overlayTex; ID3D11ShaderResourceView? overlaySrv; ID3D11PixelShader? psOver; ID3D11BlendState? overlayBlend;
    readonly ID3D11ShaderResourceView?[] overlaySrv1 = new ID3D11ShaderResourceView?[1];
    readonly ID3D11SamplerState[] overlaySamp = new ID3D11SamplerState[1];

    // UI thread: "" hides it. dpiScale: the window's scale (1.5 at 150%) so the text keeps its size.
    public void SetOverlay(string text, float dpiScale)
    {
        if (string.IsNullOrEmpty(text)) { lock (overlayGate) { overlayPixels = null; overlayDirty = true; } return; }
        using var font = new Font("Segoe UI", 11f * dpiScale, FontStyle.Regular, GraphicsUnit.Point);
        Size size;
        using (var probe = new Bitmap(1, 1)) using (var g = Graphics.FromImage(probe))
            size = Size.Ceiling(g.MeasureString(text, font, (int)(1000 * dpiScale)));
        int pad = (int)(12 * dpiScale), w = size.Width + pad * 2, h = size.Height + pad * 2;
        using var bmp = new Bitmap(w, h, PixelFormat.Format32bppPArgb);
        using (var g = Graphics.FromImage(bmp))
        {
            g.Clear(Color.FromArgb(215, 18, 18, 20));
            g.TextRenderingHint = TextRenderingHint.AntiAliasGridFit;
            using var brush = new SolidBrush(Color.FromArgb(235, 235, 238));
            g.DrawString(text, font, brush, new RectangleF(pad, pad, size.Width + 1, size.Height + 1));
        }
        var data = bmp.LockBits(new Rectangle(0, 0, w, h), ImageLockMode.ReadOnly, PixelFormat.Format32bppPArgb);
        var px = new byte[w * h * 4];
        for (int y = 0; y < h; y++) System.Runtime.InteropServices.Marshal.Copy(data.Scan0 + y * data.Stride, px, y * w * 4, w * 4);
        bmp.UnlockBits(data);
        lock (overlayGate) { overlayPixels = px; overlayW = w; overlayH = h; overlayDirty = true; }
    }

    // Render thread, after the picture and before Present: top-left corner, premultiplied alpha
    unsafe void DrawOverlay()
    {
        DrawMaskEdit();
        byte[]? px; int w, h; bool dirty;
        lock (overlayGate) { px = overlayPixels; w = overlayW; h = overlayH; dirty = overlayDirty; overlayDirty = false; }
        if (dirty)
        {
            if (px == null) { overlaySrv?.Dispose(); overlayTex?.Dispose(); overlaySrv = null; overlayTex = null; }
            else
            {
                if (overlayTex == null || overlayTex.Description.Width != (uint)w || overlayTex.Description.Height != (uint)h)
                {
                    overlaySrv?.Dispose(); overlayTex?.Dispose();
                    overlayTex = dev.CreateTexture2D(new Texture2DDescription(Format.B8G8R8A8_UNorm, (uint)w, (uint)h, 1, 1, BindFlags.ShaderResource));
                    overlaySrv = dev.CreateShaderResourceView(overlayTex);
                }
                fixed (byte* p = px) ctx.UpdateSubresource(overlayTex, 0u, null, (IntPtr)p, (uint)w * 4, 0u);
            }
        }
        if (overlaySrv == null || overlayTex == null) return;
        OverlayShaders();
        var d = overlayTex.Description;
        int m = 16 * Math.Max(1, bw / 1920);
        ctx.OMSetRenderTargets(rtv!);
        ctx.OMSetBlendState(overlayBlend);
        ctx.RSSetViewport(m, m, Math.Min((int)d.Width, bw - m), Math.Min((int)d.Height, bh - m));
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList);
        ctx.VSSetShader(vs);
        ctx.PSSetShader(psOver);
        overlaySrv1[0] = overlaySrv;
        ctx.PSSetShaderResources(0, overlaySrv1);
        overlaySamp[0] = point; ctx.PSSetSamplers(0, overlaySamp);
        ctx.Draw(3u, 0u);
        ctx.OMSetBlendState(null);
        overlaySrv1[0] = null;
        ctx.PSSetShaderResources(0, overlaySrv1);
    }

    void OverlayShaders()
    {
        if (psOver != null) return;
        psOver = dev.CreatePixelShader(Compiler.Compile(OverlayHlsl, "PSOver", "over", "ps_5_0").Span);
        overlayBlend = dev.CreateBlendState(new BlendDescription(Blend.One, Blend.InverseSourceAlpha));
    }

    // Mask editing (MaskEditor): each rectangle filled with translucent red, drawn as a viewport over a 1x1 texture (no
    // full-screen upload while dragging)
    ID3D11Texture2D? maskEditTex; ID3D11ShaderResourceView? maskEditSrv;
    unsafe void DrawMaskEdit()
    {
        var m = MaskEdit;
        if (m == null || m.Length < 4) return;
        OverlayShaders();
        if (maskEditSrv == null)
        {
            uint px = (90u << 24) | (90u << 16) | (20u << 8) | 20u; // B8G8R8A8 premultiplied: alpha 90, red 90, green and blue 20
            var init = new SubresourceData((IntPtr)(&px), 4);
            maskEditTex = dev.CreateTexture2D(new Texture2DDescription(Format.B8G8R8A8_UNorm, 1, 1, 1, 1, BindFlags.ShaderResource), init);
            maskEditSrv = dev.CreateShaderResourceView(maskEditTex);
        }
        ctx.OMSetRenderTargets(rtv!);
        ctx.OMSetBlendState(overlayBlend);
        ctx.IASetPrimitiveTopology(PrimitiveTopology.TriangleList);
        ctx.VSSetShader(vs);
        ctx.PSSetShader(psOver);
        overlaySrv1[0] = maskEditSrv; ctx.PSSetShaderResources(0, overlaySrv1);
        overlaySamp[0] = point; ctx.PSSetSamplers(0, overlaySamp);
        for (int i = 0; i + 3 < m.Length; i += 4)
        {
            int x0 = (int)(m[i] * bw), y0 = (int)(m[i + 1] * bh), x1 = (int)(m[i + 2] * bw), y1 = (int)(m[i + 3] * bh);
            if (x1 - x0 < 1 || y1 - y0 < 1) continue;
            ctx.RSSetViewport(x0, y0, x1 - x0, y1 - y0);
            ctx.Draw(3u, 0u);
        }
        ctx.OMSetBlendState(null);
        overlaySrv1[0] = null; ctx.PSSetShaderResources(0, overlaySrv1);
    }
}
