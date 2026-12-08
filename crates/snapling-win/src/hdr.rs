//! HDR monitor frames (half-float scRGB) into the 8-bit sRGB texture the recorder works with.
//! The pixel shader is `snapling_core::hdr::encode` in HLSL: keep the two in step.

use std::cell::RefCell;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_CONSTANT_BUFFER, D3D11_BUFFER_DESC, D3D11_SUBRESOURCE_DATA, D3D11_USAGE_IMMUTABLE,
    D3D11_VIEWPORT, ID3D11Buffer, ID3D11Device, ID3D11DeviceContext, ID3D11PixelShader,
    ID3D11RenderTargetView, ID3D11ShaderResourceView, ID3D11Texture2D, ID3D11VertexShader,
};
use windows::core::{Interface, PCSTR, s};

const HLSL: &str = "
cbuffer C : register(b0) { float4 k; }
Texture2D<float4> src : register(t0);
float4 vs(uint i : SV_VertexID) : SV_Position {
    float2 uv = float2((i << 1) & 2, i & 2);
    return float4(uv * float2(2, -2) + float2(-1, 1), 0, 1);
}
float4 ps(float4 p : SV_Position) : SV_Target {
    float3 v = max(src.Load(int3(p.xy + k.xy, 0)).rgb * k.z, 0);
    v /= max(max(v.r, max(v.g, v.b)), 1);
    float3 lo = 12.92 * v;
    float3 hi = 1.055 * pow(v, 1 / 2.4) - 0.055;
    return float4(v <= 0.0031308 ? lo : hi, 1);
}";

pub(crate) struct Tonemap {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cb: ID3D11Buffer,
    rtv: ID3D11RenderTargetView,
    size: (f32, f32),
    views: RefCell<Vec<(usize, ID3D11ShaderResourceView)>>,
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<Vec<u8>, String> {
    let (mut code, mut errs): (Option<ID3DBlob>, Option<ID3DBlob>) = (None, None);
    let blob_bytes = |b: &ID3DBlob| unsafe {
        std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize()).to_vec()
    };
    unsafe {
        D3DCompile(
            HLSL.as_ptr().cast(),
            HLSL.len(),
            PCSTR::null(),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errs),
        )
    }
    .map_err(|e| {
        let log = errs.as_ref().map(blob_bytes).unwrap_or_default();
        format!("D3DCompile: {e} {}", String::from_utf8_lossy(&log))
    })?;
    code.as_ref()
        .map(blob_bytes)
        .ok_or_else(|| "D3DCompile: empty".into())
}

impl Tonemap {
    /// Draws into `held`; reads the `crop` of the frame, `scale` = `snapling_core::hdr::sdr_scale`.
    pub(crate) fn new(
        device: &ID3D11Device,
        held: &ID3D11Texture2D,
        crop: RECT,
        scale: f32,
    ) -> Result<Self, String> {
        let e = |what: &'static str| move |e: windows::core::Error| format!("{what}: {e}");
        let (vs_code, ps_code) = (
            compile(s!("vs"), s!("vs_5_0"))?,
            compile(s!("ps"), s!("ps_5_0"))?,
        );
        let (mut vs, mut ps, mut cb, mut rtv) = (None, None, None, None);
        unsafe {
            device
                .CreateVertexShader(&vs_code, None, Some(&mut vs))
                .map_err(e("CreateVertexShader"))?;
            device
                .CreatePixelShader(&ps_code, None, Some(&mut ps))
                .map_err(e("CreatePixelShader"))?;
            let k = [crop.left as f32, crop.top as f32, scale, 0.0];
            let init = D3D11_SUBRESOURCE_DATA {
                pSysMem: k.as_ptr().cast(),
                ..Default::default()
            };
            let desc = D3D11_BUFFER_DESC {
                ByteWidth: 16,
                Usage: D3D11_USAGE_IMMUTABLE,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            };
            device
                .CreateBuffer(&desc, Some(&init), Some(&mut cb))
                .map_err(e("CreateBuffer"))?;
            device
                .CreateRenderTargetView(held, None, Some(&mut rtv))
                .map_err(e("CreateRenderTargetView"))?;
        }
        let empty = || "hdr: empty object".to_string();
        Ok(Self {
            vs: vs.ok_or_else(empty)?,
            ps: ps.ok_or_else(empty)?,
            cb: cb.ok_or_else(empty)?,
            rtv: rtv.ok_or_else(empty)?,
            views: RefCell::new(Vec::new()),
            size: (
                (crop.right - crop.left) as f32,
                (crop.bottom - crop.top) as f32,
            ),
        })
    }

    pub(crate) fn run(
        &self,
        device: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        frame: &ID3D11Texture2D,
    ) -> windows::core::Result<()> {
        let key = frame.as_raw() as usize;
        let cached = self
            .views
            .borrow()
            .iter()
            .find(|v| v.0 == key)
            .map(|v| v.1.clone());
        let srv = match cached {
            Some(v) => v,
            None => {
                let mut v = None;
                unsafe { device.CreateShaderResourceView(frame, None, Some(&mut v)) }?;
                let v = v.ok_or_else(windows::core::Error::empty)?;
                self.views.borrow_mut().push((key, v.clone()));
                v
            }
        };
        let view = D3D11_VIEWPORT {
            Width: self.size.0,
            Height: self.size.1,
            MaxDepth: 1.0,
            ..Default::default()
        };
        unsafe {
            ctx.ClearState();
            ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetShaderResources(0, Some(&[Some(srv)]));
            ctx.RSSetViewports(Some(&[view]));
            ctx.OMSetRenderTargets(Some(&[Some(self.rtv.clone())]), None);
            ctx.Draw(3, 0);
            ctx.ClearState();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shaders_compile() {
        assert!(!compile(s!("vs"), s!("vs_5_0")).unwrap().is_empty());
        assert!(!compile(s!("ps"), s!("ps_5_0")).unwrap().is_empty());
    }
}
