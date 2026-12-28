use crate::{DevicePixels, Size};
use std::sync::Arc;
use windows::Win32::Graphics::Direct3D11::{
    ID3D11Device, ID3D11DeviceContext, ID3D11ShaderResourceView,
};

/// Draws custom Direct3D 11 content that is composited inside the GPUI scene.
///
/// The renderer calls [`D3d11Painter::paint`] on the UI thread before it draws the scene, with
/// its own device and immediate context. The painter renders into a texture it owns and returns a
/// view of it. The texture holds premultiplied alpha and is drawn at the element's z-order.
///
/// The painter may change any pipeline state except the current rasterizer state and compute state:
/// the renderer restores the rasterizer state and rebinds everything else that it uses.
pub trait D3d11Painter {
    /// Renders at `size` and returns the view to sample. Return the previous view if nothing changed.
    ///
    /// Resources must be recreated when `device` is a different device than in the last call.
    fn paint(
        &self,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        size: Size<DevicePixels>,
    ) -> anyhow::Result<ID3D11ShaderResourceView>;
}

/// A [`D3d11Painter`] that can be passed to [`crate::surface`].
#[derive(Clone)]
pub struct D3d11Surface(Arc<dyn D3d11Painter>);

impl D3d11Surface {
    /// Wraps a painter.
    pub fn new(painter: Arc<dyn D3d11Painter>) -> Self {
        Self(painter)
    }

    /// The painter that fills this surface.
    pub fn painter(&self) -> &dyn D3d11Painter {
        &*self.0
    }

    /// Identifies the painter for the lifetime of the scene.
    pub fn key(&self) -> usize {
        Arc::as_ptr(&self.0) as *const () as usize
    }
}

impl std::fmt::Debug for D3d11Surface {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("D3d11Surface")
    }
}
