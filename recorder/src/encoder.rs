//! Hardware H.264 through Media Foundation. One code path covers NVIDIA, AMD and Intel.
use anyhow::{anyhow, bail, Context, Result};
use std::collections::VecDeque;
use std::mem::ManuallyDrop;
use windows::core::{Interface, GUID, PWSTR};
use windows::Win32::Foundation::{LUID, VARIANT_BOOL};
use windows::Win32::Graphics::Direct3D11::{ID3D11Device, ID3D11Texture2D};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Variant::*;

pub struct Encoded {
    pub index: i64,
    pub key: bool,
    pub data: Vec<u8>,
}

pub struct Encoder {
    mft: IMFTransform,
    events: IMFMediaEventGenerator,
    _manager: IMFDXGIDeviceManager,
    pending: VecDeque<(i64, ID3D11Texture2D)>,
    wanted: u32,
    pub in_flight: u32,
    fps: u32,
    pub name: String,
    pub header: Vec<u8>,
}

fn pack(a: u32, b: u32) -> u64 {
    (a as u64) << 32 | b as u64
}

fn variant_u32(v: u32) -> VARIANT {
    VARIANT { Anonymous: VARIANT_0 { Anonymous: ManuallyDrop::new(VARIANT_0_0 { vt: VT_UI4, Anonymous: VARIANT_0_0_0 { ulVal: v }, ..Default::default() }) } }
}

fn variant_bool(v: bool) -> VARIANT {
    VARIANT { Anonymous: VARIANT_0 { Anonymous: ManuallyDrop::new(VARIANT_0_0 { vt: VT_BOOL, Anonymous: VARIANT_0_0_0 { boolVal: VARIANT_BOOL::from(v) }, ..Default::default() }) } }
}

impl Encoder {
    pub fn new(device: &ID3D11Device, luid: LUID, w: u32, h: u32, fps: u32, bitrate: u32) -> Result<Self> {
        unsafe {
            let mut token = 0;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.context("no DXGI manager")?;
            manager.ResetDevice(device, token)?;

            let (mft, name) = Self::find(luid)?;
            let attrs = mft.GetAttributes()?;
            attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
            mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize).context("encoder rejected the GPU device")?;

            // Not every encoder supports every knob, so these are best effort.
            if let Ok(api) = mft.cast::<ICodecAPI>() {
                let set = |k: &GUID, v: VARIANT| {
                    let _ = api.SetValue(k, &v);
                };
                set(&CODECAPI_AVEncCommonRateControlMode, variant_u32(eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32));
                set(&CODECAPI_AVEncCommonMeanBitRate, variant_u32(bitrate));
                set(&CODECAPI_AVEncCommonMaxBitRate, variant_u32(bitrate / 2 * 3));
                set(&CODECAPI_AVEncMPVGOPSize, variant_u32(fps));
                set(&CODECAPI_AVEncMPVDefaultBPictureCount, variant_u32(0));
                set(&CODECAPI_AVLowLatencyMode, variant_bool(true));
            }

            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
            out.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_High.0 as u32)?;
            Self::common(&out, w, h, fps)?;
            mft.SetOutputType(0, &out, 0).with_context(|| format!("{name} rejected {w}x{h} at {fps} fps"))?;

            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            Self::common(&inp, w, h, fps)?;
            mft.SetInputType(0, &inp, 0).context("encoder rejected NV12 input")?;

            let events: IMFMediaEventGenerator = mft.cast()?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
            let mut enc = Self { mft, events, _manager: manager, pending: VecDeque::new(), wanted: 0, in_flight: 0, fps, name, header: vec![] };
            enc.read_header();
            Ok(enc)
        }
    }

    unsafe fn common(t: &IMFMediaType, w: u32, h: u32, fps: u32) -> Result<()> {
        t.SetUINT64(&MF_MT_FRAME_SIZE, pack(w, h))?;
        t.SetUINT64(&MF_MT_FRAME_RATE, pack(fps, 1))?;
        t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, pack(1, 1))?;
        t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
        t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
        Ok(())
    }

    /// The encoder must live on the GPU that owns the screen, or frames would be copied through system memory.
    unsafe fn find(luid: LUID) -> Result<(IMFTransform, String)> {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.context("no attributes")?;
        let bytes = std::slice::from_raw_parts(&luid as *const LUID as *const u8, std::mem::size_of::<LUID>());
        attrs.SetBlob(&MFT_ENUM_ADAPTER_LUID, bytes)?;
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let mut list: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0;
        MFTEnum2(MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER, Some(&input), Some(&output), &attrs, &mut list, &mut count)?;
        let mut found = Vec::new();
        for i in 0..count as usize {
            found.extend((*list.add(i)).take());
        }
        CoTaskMemFree(Some(list as _));
        let mut last = anyhow!("This graphics card has no hardware H.264 encoder that Windows can use");
        for a in found {
            let mut s = PWSTR::null();
            let mut len = 0;
            let name = if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut s, &mut len).is_ok() {
                let n = s.to_string().unwrap_or_default();
                CoTaskMemFree(Some(s.0 as _));
                n
            } else {
                "Hardware encoder".into()
            };
            match a.ActivateObject::<IMFTransform>() {
                Ok(t) => return Ok((t, name)),
                Err(e) => last = anyhow!("{name}: {e}"),
            }
        }
        Err(last)
    }

    fn read_header(&mut self) {
        unsafe {
            if let Ok(t) = self.mft.GetOutputCurrentType(0) {
                if let Ok(n) = t.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER) {
                    let mut b = vec![0u8; n as usize];
                    if t.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut b, None).is_ok() {
                        self.header = b;
                    }
                }
            }
        }
    }

    pub fn submit(&mut self, index: i64, tex: &ID3D11Texture2D) {
        self.pending.push_back((index, tex.clone()));
    }

    pub fn backlog(&self) -> usize {
        self.pending.len()
    }

    /// Frames whose pictures are still needed: waiting, or being encoded right now.
    pub fn busy(&self) -> usize {
        self.pending.len() + self.in_flight as usize
    }

    /// Feed waiting frames and collect finished ones. Never blocks.
    pub fn pump(&mut self, mut sink: impl FnMut(Encoded)) -> Result<()> {
        unsafe {
            loop {
                match self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(ev) => {
                        ev.GetStatus()?.ok()?;
                        match MF_EVENT_TYPE(ev.GetType()? as i32) {
                            t if t == METransformNeedInput => self.wanted += 1,
                            t if t == METransformHaveOutput => {
                                if let Some(e) = self.output()? {
                                    self.in_flight = self.in_flight.saturating_sub(1);
                                    sink(e);
                                }
                            }
                            t if t == MEError => bail!("encoder stopped"),
                            _ => {}
                        }
                    }
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                    Err(e) => return Err(e.into()),
                }
            }
            while self.wanted > 0 {
                let Some((index, tex)) = self.pending.pop_front() else { break };
                let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &tex, 0, false)?;
                buf.SetCurrentLength(buf.cast::<IMF2DBuffer>()?.GetContiguousLength()?)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buf)?;
                let at = |i: i64| i * 10_000_000 / self.fps as i64;
                sample.SetSampleTime(at(index))?;
                sample.SetSampleDuration(at(index + 1) - at(index))?;
                self.mft.ProcessInput(0, &sample, 0)?;
                self.wanted -= 1;
                self.in_flight += 1;
            }
        }
        Ok(())
    }

    unsafe fn output(&mut self) -> Result<Option<Encoded>> {
        let mut out = [MFT_OUTPUT_DATA_BUFFER::default()];
        let info = self.mft.GetOutputStreamInfo(0)?;
        if info.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32 == 0 {
            let s = MFCreateSample()?;
            s.AddBuffer(&MFCreateMemoryBuffer(info.cbSize)?)?;
            out[0].pSample = ManuallyDrop::new(Some(s));
        }
        let mut status = 0;
        let r = self.mft.ProcessOutput(0, &mut out, &mut status);
        let sample = ManuallyDrop::take(&mut out[0].pSample);
        drop(ManuallyDrop::take(&mut out[0].pEvents));
        match r {
            Ok(()) => {}
            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                let t = self.mft.GetOutputAvailableType(0, 0)?;
                self.mft.SetOutputType(0, &t, 0)?;
                self.read_header();
                return Ok(None);
            }
            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        let sample = sample.context("encoder returned nothing")?;
        if self.header.is_empty() {
            self.read_header();
        }
        let key = sample.GetUINT32(&MFSampleExtension_CleanPoint).unwrap_or(0) != 0;
        let index = (sample.GetSampleTime()? * self.fps as i64 + 5_000_000) / 10_000_000;
        let buf = sample.ConvertToContiguousBuffer()?;
        let (mut p, mut len) = (std::ptr::null_mut(), 0);
        buf.Lock(&mut p, None, Some(&mut len))?;
        let data = std::slice::from_raw_parts(p, len as usize).to_vec();
        buf.Unlock()?;
        Ok(Some(Encoded { index, key, data }))
    }
}

impl Drop for Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Ok(s) = self.mft.cast::<IMFShutdown>() {
                let _ = s.Shutdown();
            }
        }
    }
}
