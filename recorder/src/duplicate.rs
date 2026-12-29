//! Desktop Duplication: records a whole screen without the yellow outline that Windows 10 draws around captured things.
//! Newer Windows can hide that outline, so `video.rs` only uses this where it can't.
use anyhow::{bail, Context, Result};
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::HMONITOR;

use crate::ring::SEC;
use crate::util::now;

/// Can this Windows leave out the outline by itself?
pub fn needed() -> bool {
    use windows::Foundation::Metadata::ApiInformation;
    std::env::var_os("HINDSIGHT_TEST_DUPLICATE").is_some()
        || !ApiInformation::IsPropertyPresent(&"Windows.Graphics.Capture.GraphicsCaptureSession".into(), &"IsBorderRequired".into()).unwrap_or(true)
}

/// Temporary: the lock screen or a "Do you want to allow" question is showing, or the screen is changing.
fn passing(e: &windows::core::Error) -> bool {
    [E_ACCESSDENIED, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_SESSION_DISCONNECTED].contains(&e.code())
}

pub enum Next {
    Picture(ID3D11Texture2D),
    Nothing,
    /// The screen has another size or direction now.
    Changed,
}

pub struct Duplicate {
    device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    monitor: HMONITOR,
    dup: Option<IDXGIOutputDuplication>,
    painter: Painter,
    /// As people see it, after turning.
    pub size: (u32, u32),
    turn: u32,
    began: i64,
    lost: i64,
    retry: i64,
    /// The screen without the pointer, and a copy with it.
    clean: Option<ID3D11Texture2D>,
    shown: Option<ID3D11Texture2D>,
    ready: bool,
    pointer: Option<Pointer>,
    at: (i32, i32),
    visible: bool,
}

type Opened = (IDXGIOutputDuplication, (u32, u32), u32);

unsafe fn open(device: &ID3D11Device, mon: HMONITOR) -> Result<windows::core::Result<Opened>> {
    let f: IDXGIFactory1 = CreateDXGIFactory1()?;
    let luid = device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()?.AdapterLuid;
    for a in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
        if a.GetDesc1()?.AdapterLuid != luid {
            continue;
        }
        for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
            let d = o.GetDesc()?;
            if d.Monitor == mon {
                let r = d.DesktopCoordinates;
                let size = ((r.right - r.left) as u32, (r.bottom - r.top) as u32);
                let turn = (d.Rotation.0 - DXGI_MODE_ROTATION_IDENTITY.0).clamp(0, 3) as u32;
                return Ok(o.cast::<IDXGIOutput1>()?.DuplicateOutput(device).map(|d| (d, size, turn)));
            }
        }
    }
    bail!("The screen is gone")
}

impl Duplicate {
    /// None if this screen can't be recorded this way, for example on some laptops with two graphics cards.
    pub unsafe fn new(device: &ID3D11Device, ctx: &ID3D11DeviceContext, mon: HMONITOR) -> Result<Option<Self>> {
        let (dup, size, turn) = match open(device, mon)? {
            Ok(d) => d,
            Err(e) if passing(&e) => bail!("Windows doesn't allow recording this screen right now"),
            Err(_) => return Ok(None),
        };
        Ok(Some(Self {
            painter: Painter::new(device, turn)?,
            device: device.clone(),
            ctx: ctx.clone(),
            monitor: mon,
            dup: Some(dup),
            size,
            turn,
            began: now(),
            lost: 0,
            retry: 0,
            clean: None,
            shown: None,
            ready: false,
            pointer: None,
            at: (0, 0),
            visible: false,
        }))
    }

    /// The newest picture, if anything changed. While `hold` is set, what's on the screen is thrown away.
    pub unsafe fn next(&mut self, hold: bool) -> Result<Next> {
        if self.dup.is_none() {
            if now() < self.retry {
                return Ok(Next::Nothing);
            }
            self.retry = now() + SEC / 4;
            match open(&self.device, self.monitor)? {
                Ok((d, size, turn)) => {
                    if (size, turn) != (self.size, self.turn) {
                        return Ok(Next::Changed);
                    }
                    (self.dup, self.ready, self.began) = (Some(d), false, now());
                }
                Err(e) if passing(&e) || now() - self.lost < 5 * SEC => return Ok(Next::Nothing),
                Err(e) => return Err(e).context("The screen can't be recorded any more"),
            }
        }
        let mut changed = false;
        // Windows gathers everything since the last call in one frame, so this rarely goes round twice.
        for _ in 0..3 {
            let dup = self.dup.clone().context("no duplication")?;
            let (mut info, mut frame) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
            match dup.AcquireNextFrame(0, &mut info, &mut frame) {
                Ok(()) => {}
                Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => break,
                Err(e) if passing(&e) || e.code() == DXGI_ERROR_INVALID_CALL => {
                    (self.dup, self.lost, self.retry) = (None, now(), 0);
                    break;
                }
                Err(e) => return Err(e.into()),
            }
            let r = self.take(&dup, &info, frame, hold);
            let _ = dup.ReleaseFrame();
            changed |= r?;
        }
        if hold || !changed || !self.ready {
            return Ok(Next::Nothing);
        }
        let clean = self.clean.clone().context("no picture")?;
        let pointer = self.pointer.as_ref().filter(|_| self.visible);
        if self.turn == 0 && pointer.is_none() {
            return Ok(Next::Picture(clean));
        }
        let shown = match &self.shown {
            Some(t) => t.clone(),
            None => self.shown.insert(texture(&self.device, self.size, DXGI_FORMAT_B8G8R8A8_UNORM)?).clone(),
        };
        if self.turn == 0 {
            self.ctx.CopyResource(&shown, &clean);
        }
        self.painter.paint(&self.device, &self.ctx, &shown, self.size, (self.turn > 0).then_some(&clean), pointer.map(|p| (p, self.at)))?;
        Ok(Next::Picture(shown))
    }

    unsafe fn take(&mut self, dup: &IDXGIOutputDuplication, info: &DXGI_OUTDUPL_FRAME_INFO, frame: Option<IDXGIResource>, hold: bool) -> Result<bool> {
        let mut changed = false;
        if info.LastMouseUpdateTime != 0 {
            let p = info.PointerPosition;
            self.visible = p.Visible.as_bool();
            if self.visible {
                self.at = (p.Position.x, p.Position.y);
            }
            changed = true;
        }
        if info.PointerShapeBufferSize > 0 {
            let mut data = vec![0u8; info.PointerShapeBufferSize as usize];
            let (mut need, mut kind) = (0, DXGI_OUTDUPL_POINTER_SHAPE_INFO::default());
            if dup.GetFramePointerShape(data.len() as u32, data.as_mut_ptr() as _, &mut need, &mut kind).is_ok() {
                self.pointer = shape(&kind, &data).and_then(|s| Pointer::new(&self.device, &s).ok());
                changed = true;
            }
        }
        // The very first frame can be an empty one without a time. On a screen where nothing moves it is all there is.
        if !hold && (info.LastPresentTime != 0 || !self.ready) {
            let tex: ID3D11Texture2D = frame.context("no frame")?.cast()?;
            if self.clean.is_none() {
                let mut d = D3D11_TEXTURE2D_DESC::default();
                tex.GetDesc(&mut d);
                self.clean = Some(texture(&self.device, (d.Width, d.Height), d.Format)?);
            }
            self.ctx.CopyResource(self.clean.as_ref().context("no picture")?, &tex);
            self.ready |= info.LastPresentTime != 0 || now() - self.began > SEC / 2;
            changed = true;
        }
        Ok(changed)
    }
}

unsafe fn texture(device: &ID3D11Device, size: (u32, u32), format: DXGI_FORMAT) -> Result<ID3D11Texture2D> {
    let mut t = None;
    device.CreateTexture2D(&desc(size, format), None, Some(&mut t))?;
    t.context("no texture")
}

fn desc(size: (u32, u32), format: DXGI_FORMAT) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: size.0,
        Height: size.1,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    }
}

/// A mouse pointer in two layers: one that covers the screen, and one that turns its colours around, as text cursors do.
#[derive(Debug, PartialEq)]
struct Shape {
    size: (u32, u32),
    cover: Vec<u8>,
    invert: Option<Vec<u8>>,
}

fn shape(i: &DXGI_OUTDUPL_POINTER_SHAPE_INFO, data: &[u8]) -> Option<Shape> {
    let (w, pitch) = (i.Width as usize, i.Pitch as usize);
    let mono = i.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME.0 as u32;
    let masked = i.Type == DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR.0 as u32;
    let h = if mono { i.Height as usize / 2 } else { i.Height as usize };
    let row = if mono { w.div_ceil(8) } else { w * 4 };
    if w == 0 || h == 0 || w > 1024 || h > 1024 || pitch < row || data.len() < pitch * i.Height as usize {
        return None;
    }
    let (mut cover, mut invert) = (vec![0u8; w * h * 4], vec![0u8; w * h * 4]);
    for y in 0..h {
        for x in 0..w {
            let o = (y * w + x) * 4;
            if mono {
                let bit = |y: usize| data[y * pitch + x / 8] >> (7 - x % 8) & 1 == 1;
                match (bit(y), bit(y + h)) {
                    (false, white) => cover[o..o + 4].copy_from_slice(&if white { [255; 4] } else { [0, 0, 0, 255] }),
                    (true, true) => invert[o..o + 4].fill(255),
                    (true, false) => {}
                }
            } else {
                let p = &data[y * pitch + x * 4..][..4];
                match (masked, p[3]) {
                    (true, 0) => cover[o..o + 4].copy_from_slice(&[p[0], p[1], p[2], 255]),
                    (true, _) => invert[o..o + 4].copy_from_slice(p),
                    (false, a) => {
                        for c in 0..3 {
                            cover[o + c] = ((p[c] as u32 * a as u32 + 127) / 255) as u8;
                        }
                        cover[o + 3] = a;
                    }
                }
            }
        }
    }
    let used = invert.chunks(4).any(|p| p[..3] != [0; 3]);
    Some(Shape { size: (w as u32, h as u32), cover, invert: used.then_some(invert) })
}

struct Pointer {
    size: (u32, u32),
    cover: ID3D11ShaderResourceView,
    invert: Option<ID3D11ShaderResourceView>,
}

impl Pointer {
    unsafe fn new(device: &ID3D11Device, s: &Shape) -> Result<Self> {
        let layer = |px: &[u8]| -> Result<ID3D11ShaderResourceView> {
            let mut t = None;
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as _, SysMemPitch: s.size.0 * 4, SysMemSlicePitch: 0 };
            device.CreateTexture2D(&desc(s.size, DXGI_FORMAT_B8G8R8A8_UNORM), Some(&init), Some(&mut t))?;
            view(device, &t.context("no texture")?)
        };
        Ok(Self { size: s.size, cover: layer(&s.cover)?, invert: s.invert.as_deref().map(layer).transpose()? })
    }
}

unsafe fn view(device: &ID3D11Device, t: &ID3D11Texture2D) -> Result<ID3D11ShaderResourceView> {
    let mut v = None;
    device.CreateShaderResourceView(t, None, Some(&mut v))?;
    v.context("no view")
}

/// Draws a picture over the whole viewport, turned by `T` quarters.
const SHADER: &str = "
Texture2D t : register(t0);
void vs(uint i : SV_VertexID, out float4 p : SV_Position, out float2 uv : TEXCOORD) {
  float2 d = float2(i & 1, i >> 1);
  p = float4(d.x * 2 - 1, 1 - d.y * 2, 0, 1);
#if T == 1
  uv = float2(d.y, 1 - d.x);
#elif T == 2
  uv = 1 - d;
#elif T == 3
  uv = float2(1 - d.y, d.x);
#else
  uv = d;
#endif
}
float4 ps(float4 p : SV_Position, float2 uv : TEXCOORD) : SV_Target {
  float w, h; t.GetDimensions(w, h);
  return t.Load(int3(uv * float2(w, h), 0));
}";

struct Painter {
    turned: ID3D11VertexShader,
    straight: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    cover: ID3D11BlendState,
    invert: ID3D11BlendState,
}

impl Painter {
    unsafe fn new(device: &ID3D11Device, turn: u32) -> Result<Self> {
        let build = |turn: u32, entry: PCSTR, target: PCSTR| -> Result<ID3DBlob> {
            let src = format!("#define T {turn}\n{SHADER}");
            let (mut code, mut why) = (None, None);
            let r = D3DCompile(src.as_ptr() as _, src.len(), None, None, None, entry, target, 0, 0, &mut code, Some(&mut why));
            r.with_context(|| why.map(|b| String::from_utf8_lossy(bytes(&b)).into_owned()).unwrap_or_default())?;
            code.context("no shader")
        };
        let vertex = |turn| -> Result<ID3D11VertexShader> {
            let mut s = None;
            device.CreateVertexShader(bytes(&build(turn, s!("vs"), s!("vs_4_0"))?), None, Some(&mut s))?;
            s.context("no shader")
        };
        let mut ps = None;
        device.CreatePixelShader(bytes(&build(0, s!("ps"), s!("ps_4_0"))?), None, Some(&mut ps))?;
        let blend = |src, dst| -> Result<ID3D11BlendState> {
            let mut d = D3D11_BLEND_DESC::default();
            d.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: src,
                DestBlend: dst,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_ONE,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: 7,
            };
            let mut b = None;
            device.CreateBlendState(&d, Some(&mut b))?;
            b.context("no blend state")
        };
        Ok(Self {
            turned: vertex(turn)?,
            straight: vertex(0)?,
            ps: ps.context("no shader")?,
            cover: blend(D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA)?,
            invert: blend(D3D11_BLEND_INV_DEST_COLOR, D3D11_BLEND_INV_SRC_COLOR)?,
        })
    }

    unsafe fn paint(&self, device: &ID3D11Device, ctx: &ID3D11DeviceContext, onto: &ID3D11Texture2D, size: (u32, u32), turned: Option<&ID3D11Texture2D>, pointer: Option<(&Pointer, (i32, i32))>) -> Result<()> {
        let mut target = None;
        device.CreateRenderTargetView(onto, None, Some(&mut target))?;
        ctx.OMSetRenderTargets(Some(&[target]), None);
        ctx.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
        ctx.PSSetShader(&self.ps, None);
        let draw = |v: &ID3D11ShaderResourceView, at: (i32, i32), size: (u32, u32), blend: Option<&ID3D11BlendState>| {
            ctx.OMSetBlendState(blend, None, u32::MAX);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: at.0 as f32, TopLeftY: at.1 as f32, Width: size.0 as f32, Height: size.1 as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));
            ctx.PSSetShaderResources(0, Some(&[Some(v.clone())]));
            ctx.Draw(4, 0);
        };
        if let Some(t) = turned {
            ctx.VSSetShader(&self.turned, None);
            draw(&view(device, t)?, (0, 0), size, None);
        }
        if let Some((p, at)) = pointer {
            ctx.VSSetShader(&self.straight, None);
            draw(&p.cover, at, p.size, Some(&self.cover));
            if let Some(i) = &p.invert {
                draw(i, at, p.size, Some(&self.invert));
            }
        }
        // Let go of both, or the next step can't read them.
        ctx.PSSetShaderResources(0, Some(&[None]));
        ctx.OMSetRenderTargets(None, None);
        Ok(())
    }
}

unsafe fn bytes(b: &ID3DBlob) -> &[u8] {
    std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn device(kind: D3D_DRIVER_TYPE) -> (ID3D11Device, ID3D11DeviceContext) {
        let (mut d, mut c) = (None, None);
        D3D11CreateDevice(None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d), None, Some(&mut c)).unwrap();
        (d.unwrap(), c.unwrap())
    }

    unsafe fn read(d: &ID3D11Device, c: &ID3D11DeviceContext, t: &ID3D11Texture2D) -> (u32, Vec<[u8; 3]>) {
        let mut i = D3D11_TEXTURE2D_DESC::default();
        t.GetDesc(&mut i);
        (i.Usage, i.BindFlags, i.MiscFlags, i.CPUAccessFlags) = (D3D11_USAGE_STAGING, 0, 0, D3D11_CPU_ACCESS_READ.0 as u32);
        let mut s = None;
        d.CreateTexture2D(&i, None, Some(&mut s)).unwrap();
        let s = s.unwrap();
        c.CopyResource(&s, t);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        c.Map(&s, 0, D3D11_MAP_READ, 0, Some(&mut m)).unwrap();
        let mut out = vec![];
        for y in 0..i.Height as usize {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), i.Width as usize * 4);
            out.extend(row.chunks(4).map(|p| [p[2], p[1], p[0]]));
        }
        c.Unmap(&s, 0);
        (i.Width, out)
    }

    fn info(kind: DXGI_OUTDUPL_POINTER_SHAPE_TYPE, w: u32, h: u32, pitch: u32) -> DXGI_OUTDUPL_POINTER_SHAPE_INFO {
        DXGI_OUTDUPL_POINTER_SHAPE_INFO { Type: kind.0 as u32, Width: w, Height: h, Pitch: pitch, HotSpot: POINT::default() }
    }

    #[test]
    fn pointers_look_right() {
        unsafe {
            let (d, c) = device(D3D_DRIVER_TYPE_WARP);
            let p = Painter::new(&d, 0).unwrap();
            let paint = |i, data: &[u8], at| {
                let t = texture(&d, (6, 1), DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
                let mut v = None;
                d.CreateRenderTargetView(&t, None, Some(&mut v)).unwrap();
                c.ClearRenderTargetView(&v.unwrap(), &[1.0, 0.2, 0.0, 1.0]);
                let s = Pointer::new(&d, &shape(&i, data).unwrap()).unwrap();
                p.paint(&d, &c, &t, (6, 1), None, Some((&s, at))).unwrap();
                read(&d, &c, &t).1
            };
            let (back, black, white, turned) = ([255, 51, 0], [0; 3], [255; 3], [0, 204, 255]);
            // Two bits per dot: black, white, see-through, inverted.
            let mono = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MONOCHROME, 4, 2, 1);
            assert_eq!(paint(mono, &[0b0011_0000, 0b0101_0000], (1, 0)), [back, black, white, back, turned, back]);
            // Partly outside the screen.
            assert_eq!(paint(mono, &[0b0011_0000, 0b0101_0000], (-1, 0)), [white, back, turned, back, back, back]);
            let colour = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_COLOR, 2, 1, 8);
            assert_eq!(paint(colour, &[255, 0, 0, 255, 0, 0, 0, 0], (0, 0))[..2], [[0, 0, 255], back]);
            let masked = info(DXGI_OUTDUPL_POINTER_SHAPE_TYPE_MASKED_COLOR, 3, 1, 12);
            assert_eq!(paint(masked, &[0, 255, 0, 0, 255, 255, 255, 255, 0, 0, 0, 255], (0, 0))[..3], [[0, 255, 0], turned, back]);
            assert_eq!(shape(&colour, &[0; 7]), None); // too short
        }
    }

    #[test]
    fn turned_screens_come_out_upright() {
        unsafe {
            let (d, c) = device(D3D_DRIVER_TYPE_WARP);
            // 3 wide, 2 high, numbered 1 to 6.
            let px: Vec<u8> = (1..=6u8).flat_map(|n| [n, n, n, 255]).collect();
            let mut t = None;
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: px.as_ptr() as _, SysMemPitch: 12, SysMemSlicePitch: 0 };
            d.CreateTexture2D(&desc((3, 2), DXGI_FORMAT_B8G8R8A8_UNORM), Some(&init), Some(&mut t)).unwrap();
            for (turn, size, want) in [(1, (2, 3), [4, 1, 5, 2, 6, 3]), (2, (3, 2), [6, 5, 4, 3, 2, 1]), (3, (2, 3), [3, 6, 2, 5, 1, 4])] {
                let out = texture(&d, size, DXGI_FORMAT_B8G8R8A8_UNORM).unwrap();
                Painter::new(&d, turn).unwrap().paint(&d, &c, &out, size, t.as_ref(), None).unwrap();
                assert_eq!(read(&d, &c, &out).1.iter().map(|p| p[0]).collect::<Vec<_>>(), want, "turned {turn}");
            }
        }
    }
}
