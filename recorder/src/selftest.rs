//! Checks the capture and encoding path with a known picture. Used by the GPU test program.
use crate::encoder::Encoder;
use crate::save::tool;
use crate::util::now;
use crate::video::{auto_bitrate, Converter, POOL};
use anyhow::{bail, Context, Result};
use std::os::windows::process::CommandExt;
use std::path::Path;
use windows::core::Interface;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

pub struct Gpu {
    pub name: String,
    pub vendor: u32,
    pub driver: String,
    /// Screens attached to it: size and whether HDR is on.
    pub screens: Vec<(i32, i32, bool)>,
    adapter: IDXGIAdapter1,
}

pub fn gpus() -> Result<Vec<Gpu>> {
    let mut out = vec![];
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        for i in 0.. {
            let Ok(a) = f.EnumAdapters1(i) else { break };
            let d = a.GetDesc1()?;
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let v = a.CheckInterfaceSupport(&IDXGIDevice::IID).unwrap_or(0) as u64;
            let mut screens = vec![];
            for o in 0.. {
                let Ok(x) = a.EnumOutputs(o) else { break };
                let r = x.GetDesc()?.DesktopCoordinates;
                let hdr = x.cast::<IDXGIOutput6>().and_then(|x| x.GetDesc1()).is_ok_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
                screens.push((r.right - r.left, r.bottom - r.top, hdr));
            }
            let end = d.Description.iter().position(|c| *c == 0).unwrap_or(128);
            let name = String::from_utf16_lossy(&d.Description[..end]);
            // Virtual screens make Windows list the same card again.
            if screens.is_empty() && out.iter().any(|g: &Gpu| g.name == name) {
                continue;
            }
            out.push(Gpu {
                name,
                vendor: d.VendorId,
                driver: format!("{}.{}.{}.{}", v >> 48, v >> 32 & 0xffff, v >> 16 & 0xffff, v & 0xffff),
                screens,
                adapter: a,
            });
        }
    }
    Ok(out)
}

/// Four by two patches under a strip of eight counter cells. Everything reaches the edges,
/// so padding or alignment mistakes by an encoder become visible.
pub const COLORS: [[u8; 3]; 8] = [[224, 112, 48], [32, 176, 64], [40, 80, 208], [235, 235, 235], [24, 24, 24], [192, 48, 160], [224, 208, 48], [128, 128, 128]];

pub fn strip(h: u32) -> u32 {
    h / 9
}

fn pattern(w: u32, h: u32, count: u32) -> Vec<u8> {
    let mut v = vec![255u8; (w * h * 4) as usize];
    let (top, body) = (strip(h), h - strip(h));
    for y in 0..h {
        for x in 0..w {
            let c = if y < top {
                [if count >> (x * 8 / w) & 1 == 1 { 235 } else { 16 }; 3]
            } else {
                COLORS[((y - top) * 2 / body * 4 + x * 4 / w) as usize]
            };
            let i = ((y * w + x) * 4) as usize;
            (v[i], v[i + 1], v[i + 2]) = (c[2], c[1], c[0]);
        }
    }
    v
}

fn decode(file: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let o = std::process::Command::new(tool("ffmpeg")).args(["-v", "error", "-nostdin", "-i"]).arg(file).args(args).creation_flags(0x0800_0000).output()?;
    if !o.status.success() || !o.stderr.is_empty() {
        bail!("video does not decode cleanly: {}", String::from_utf8_lossy(&o.stderr).lines().next().unwrap_or("unknown"));
    }
    Ok(o.stdout)
}

/// The counter shown in every frame.
pub fn counters(file: &Path) -> Result<Vec<u8>> {
    let small = decode(file, &["-map", "0:v:0", "-vf", "scale=64:36:flags=area,format=gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"])?;
    Ok(small.chunks(64 * 36).map(|f| (0..8).fold(0, |n, k| n | ((f[64 * 2 + 4 + 8 * k] > 128) as u8) << k)).collect())
}

/// Largest colour error, looking at the middle and the outer corners of the patches.
pub fn color_error(file: &Path, w: u32, h: u32, at: f64) -> Result<(u8, String)> {
    let raw = decode(file, &["-map", "0:v:0", "-ss", &format!("{at:.2}"), "-frames:v", "1", "-vf", "scale=in_color_matrix=bt709:in_range=tv,format=rgb24", "-f", "rawvideo", "-"])?;
    if raw.len() != (w * h * 3) as usize {
        bail!("wrong picture size");
    }
    let (top, body) = (strip(h), h - strip(h));
    let mut worst = (0, String::from("exact"));
    let mut check = |x: u32, y: u32, i: usize, place: &str| {
        let p = &raw[((y * w + x) * 3) as usize..][..3];
        let e = (0..3).map(|c| p[c].abs_diff(COLORS[i][c])).max().unwrap_or(0);
        if e > worst.0 {
            worst = (e, format!("{place}: wanted {:?}, got {p:?}", COLORS[i]));
        }
    };
    for (i, col) in (0..8usize).map(|i| (i, i as u32 % 4)) {
        check(col * w / 4 + w / 8, top + (i as u32 / 4) * body / 2 + body / 4, i, "middle");
    }
    check(3, h - 4, 4, "bottom left edge");
    check(w - 4, h - 4, 7, "bottom right edge");
    check(w - 4, h / 3, 3, "right edge");
    Ok(worst)
}

pub struct Encoded {
    pub encoder: String,
    pub frames: usize,
    pub slowest_ms: f64,
    /// Frames that had to wait for the encoder. The recorder would skip these.
    pub late: usize,
    /// Time from each frame being due to it being encoded, in ms.
    pub delays: Vec<f64>,
    pub mbps: f64,
}

/// Runs the recorder's real conversion and encoder on one GPU, at real-time speed, without needing a screen.
pub fn encode(gpu: &Gpu, w: u32, h: u32, fps: u32, seconds: u32, out: &Path) -> Result<Encoded> {
    unsafe {
        let (mut device, mut ctx) = (None, None);
        D3D11CreateDevice(&gpu.adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx)).context("no video device")?;
        let (device, ctx) = (device.context("no device")?, ctx.context("no context")?);
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let luid = gpu.adapter.GetDesc1()?.AdapterLuid;
        let mut enc = Encoder::new(&device, luid, w, h, fps, auto_bitrate(w, h, fps))?;
        let mut conv = Converter::new(&device, &ctx, (w, h), (w, h), fps).context("colour conversion")?;
        let mut tex = None;
        device.CreateTexture2D(
            &D3D11_TEXTURE2D_DESC {
                Width: w,
                Height: h,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            },
            None,
            Some(&mut tex),
        )?;
        let tex = tex.context("no texture")?;
        let total = (fps * seconds) as i64;
        let mut packets: Vec<(i64, bool, Vec<u8>)> = vec![];
        let (mut slowest, mut base) = (0i64, pattern(w, h, 0));
        let (mut late, mut last_late) = (0, -1);
        let mut delays: Vec<f64> = vec![];
        let start = now();
        let at = |i: i64| start + i * 10_000_000 / fps as i64;
        let mut next = 0;
        while (packets.len() as i64) < total {
            let ready = enc.busy() < POOL - 1;
            if next < total && now() >= at(next) && !ready && last_late != next {
                (late, last_late) = (late + 1, next);
            }
            if next < total && now() >= at(next) && ready {
                // Only the counter strip changes from frame to frame.
                let bar = pattern(w, strip(h).max(9), next as u32);
                let row = (w * 4) as usize;
                for y in 0..strip(h) as usize {
                    base[y * row..(y + 1) * row].copy_from_slice(&bar[..row]);
                }
                ctx.UpdateSubresource(&tex, 0, None, base.as_ptr() as _, w * 4, 0);
                enc.submit(next, &conv.convert(&tex).context("colour conversion")?);
                next += 1;
            }
            enc.pump(|p| {
                slowest = slowest.max(now() - at(p.index));
                delays.push((now() - at(p.index)) as f64 / 10_000.0);
                packets.push((p.index * 10_000_000 / fps as i64, p.key, p.data));
            })?;
            if now() - start > (seconds as i64 + 6) * 10_000_000 {
                bail!("encoder stopped: only {} of {total} frames came back ({next} sent)", packets.len());
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let refs: Vec<_> = packets.iter().map(|p| (p.0, p.1, p.2.as_slice())).collect();
        if !refs[0].1 {
            bail!("first frame is not a keyframe");
        }
        let keys = refs.iter().filter(|p| p.1).count();
        if keys < seconds as usize {
            bail!("only {keys} keyframes in {seconds} s, so clips could not start on time");
        }
        let mut f = std::io::BufWriter::new(std::fs::File::create(out)?);
        crate::mkv::write(&mut f, (w, h), fps, &enc.header, &refs)?;
        std::io::Write::flush(&mut f)?;
        let bytes: usize = refs.iter().map(|p| p.2.len()).sum();
        Ok(Encoded { encoder: enc.name.clone(), frames: refs.len(), slowest_ms: slowest as f64 / 10_000.0, late, delays, mbps: bytes as f64 * 8e-6 / seconds as f64 })
    }
}
