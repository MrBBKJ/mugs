//! Media Foundation: Microsoft's H.264 decoder, on the graphics card through Direct3D 11 when the
//! card can, else on the processor.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_MAP_READ,
    D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    CMSH264DecoderMFT, IMFDXGIBuffer, IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaType,
    IMFSample, IMFTransform, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_LOW_LATENCY, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE,
    MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE, MF_VERSION, MFMediaType_Video, MFSTARTUP_LITE,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
    MFVideoFormat_H264, MFVideoFormat_NV12,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoIncrementMTAUsage};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW,
};
use windows::core::{HRESULT, Interface, PCSTR, s, w};

use crate::{MAX_SIDE, Nv12, Picture, clip, with_start_codes};

/// 100 ns units: 30 pictures a second. The decoder only needs times that grow.
const FRAME_TIME: i64 = 333_333;
/// How long a picture is waited for. The decoder works on threads of its own and can ask for more
/// data while it is still at it, on a busy processor with few cores most of all.
const PICTURE_WAIT: Duration = Duration::from_millis(500);

/// `what` failed with this error.
fn failed(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("{what}: {:#010x}", e.code().0)
}

/// The functions of mfplat.dll, found at run time: Windows "N" and Server Core do not have it,
/// and a program linked with it would not start there.
struct Platform {
    create_sample: unsafe extern "system" fn(*mut Option<IMFSample>) -> HRESULT,
    create_buffer: unsafe extern "system" fn(u32, *mut Option<IMFMediaBuffer>) -> HRESULT,
    create_type: unsafe extern "system" fn(*mut Option<IMFMediaType>) -> HRESULT,
    create_manager:
        unsafe extern "system" fn(*mut u32, *mut Option<IMFDXGIDeviceManager>) -> HRESULT,
}

impl Platform {
    /// Loaded and started once, for as long as the program runs.
    fn get() -> Result<&'static Self, String> {
        static PLATFORM: OnceLock<Result<Platform, String>> = OnceLock::new();
        PLATFORM
            .get_or_init(Self::load)
            .as_ref()
            .map_err(Clone::clone)
    }

    #[expect(
        clippy::missing_transmute_annotations,
        reason = "the field says which function it is"
    )]
    fn load() -> Result<Self, String> {
        // SAFETY: the library comes from the system folder only and is never unloaded; each
        // function is cast to the signature documented for its name.
        unsafe {
            let dll = LoadLibraryExW(w!("mfplat.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32)
                .map_err(failed("Media Foundation"))?;
            let find = |name: PCSTR| {
                GetProcAddress(dll, name).ok_or("Media Foundation: a function is missing")
            };
            type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;
            let startup = std::mem::transmute::<_, Startup>(find(s!("MFStartup"))?);
            let platform = Self {
                create_sample: std::mem::transmute(find(s!("MFCreateSample"))?),
                create_buffer: std::mem::transmute(find(s!("MFCreateMemoryBuffer"))?),
                create_type: std::mem::transmute(find(s!("MFCreateMediaType"))?),
                create_manager: std::mem::transmute(find(s!("MFCreateDXGIDeviceManager"))?),
            };
            // COM for every thread of the program, whichever one decodes.
            CoIncrementMTAUsage().map_err(failed("COM"))?;
            startup(MF_VERSION, MFSTARTUP_LITE)
                .ok()
                .map_err(failed("Media Foundation"))?;
            Ok(platform)
        }
    }

    /// A sample with one buffer of `size` bytes, `data` copied into it.
    fn sample(&self, size: u32, data: &[u8]) -> windows::core::Result<IMFSample> {
        let (mut sample, mut buffer) = (None, None);
        // SAFETY: both calls fill the pointers given; no more than the buffer's own size is
        // copied into it while it is locked.
        unsafe {
            (self.create_sample)(&mut sample).ok()?;
            (self.create_buffer)(size, &mut buffer).ok()?;
            let sample = sample.ok_or_else(windows::core::Error::empty)?;
            let buffer = buffer.ok_or_else(windows::core::Error::empty)?;
            if !data.is_empty() {
                let (mut to, mut max) = (std::ptr::null_mut(), 0);
                buffer.Lock(&mut to, Some(&mut max), None)?;
                let len = data.len().min(max as usize);
                std::ptr::copy_nonoverlapping(data.as_ptr(), to, len);
                buffer.Unlock()?;
                buffer.SetCurrentLength(len as u32)?;
            }
            sample.AddBuffer(&buffer)?;
            Ok(sample)
        }
    }
}

/// The graphics card, and a texture the processor can read.
struct Card {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// Kept for the decoder, which uses it as long as it runs.
    _manager: IMFDXGIDeviceManager,
    staging: Option<(u32, u32, ID3D11Texture2D)>,
}

impl Card {
    /// Gives `decoder` a card that can decode; an error: it decodes on the processor.
    fn attach(platform: &Platform, decoder: &IMFTransform) -> windows::core::Result<Self> {
        let (mut device, mut context, mut manager, mut token) = (None, None, None, 0);
        // SAFETY: each call fills the pointers given; the manager stays alive with the decoder.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )?;
            let device: ID3D11Device = device.ok_or_else(windows::core::Error::empty)?;
            // The decoder has threads of its own.
            let _ = device
                .cast::<ID3D11Multithread>()?
                .SetMultithreadProtected(true);
            (platform.create_manager)(&mut token, &mut manager).ok()?;
            let manager: IMFDXGIDeviceManager = manager.ok_or_else(windows::core::Error::empty)?;
            manager.ResetDevice(&device, token)?;
            decoder.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
            Ok(Self {
                device,
                context: context.ok_or_else(windows::core::Error::empty)?,
                _manager: manager,
                staging: None,
            })
        }
    }

    /// The picture in a texture of the card.
    fn read(&mut self, buffer: &IMFDXGIBuffer, shown: &Nv12) -> Result<Picture, String> {
        let wrong = failed("H.264 picture");
        // SAFETY: the texture and the copy have one size and format; the mapped memory has
        // `RowPitch` bytes for each row of both planes and is read before it is unmapped.
        unsafe {
            let mut texture: *mut c_void = std::ptr::null_mut();
            buffer
                .GetResource(&ID3D11Texture2D::IID, &mut texture)
                .map_err(&wrong)?;
            if texture.is_null() {
                return Err("H.264 picture: no texture".into());
            }
            let texture = ID3D11Texture2D::from_raw(texture);
            let index = buffer.GetSubresourceIndex().map_err(&wrong)?;
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            texture.GetDesc(&mut desc);
            if desc.Format != DXGI_FORMAT_NV12 {
                return Err("H.264 picture: another picture format".into());
            }
            let staging = match &self.staging {
                Some((w, h, t)) if (*w, *h) == (desc.Width, desc.Height) => t.clone(),
                _ => {
                    let wanted = D3D11_TEXTURE2D_DESC {
                        Width: desc.Width,
                        Height: desc.Height,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_NV12,
                        SampleDesc: DXGI_SAMPLE_DESC {
                            Count: 1,
                            Quality: 0,
                        },
                        Usage: D3D11_USAGE_STAGING,
                        BindFlags: 0,
                        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                        MiscFlags: 0,
                    };
                    let mut made = None;
                    self.device
                        .CreateTexture2D(&wanted, None, Some(&mut made))
                        .map_err(&wrong)?;
                    let made: ID3D11Texture2D = made.ok_or("H.264 picture: no texture")?;
                    self.staging = Some((desc.Width, desc.Height, made.clone()));
                    made
                }
            };
            self.context
                .CopySubresourceRegion(&staging, 0, 0, 0, 0, &texture, index, None);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                .map_err(&wrong)?;
            let (stride, rows) = (mapped.RowPitch as usize, desc.Height as usize);
            let picture = (!mapped.pData.is_null())
                .then(|| {
                    let data = std::slice::from_raw_parts(
                        mapped.pData.cast::<u8>(),
                        stride * (rows + rows / 2),
                    );
                    Nv12 {
                        stride,
                        rows,
                        ..*shown
                    }
                    .picture(data)
                })
                .flatten();
            self.context.Unmap(&staging, 0);
            picture.ok_or_else(|| "H.264 picture: without its planes".into())
        }
    }
}

pub fn works() -> bool {
    clip::decodes(Decoder::new).is_ok()
}

pub struct Decoder {
    platform: &'static Platform,
    decoder: IMFTransform,
    card: Option<Card>,
    /// The parameter sets with start codes, until they went in with the first picture.
    sets: Vec<u8>,
    /// Where the planes are in a buffer of the processor, as the decoder last said.
    shown: Nv12,
    time: i64,
}

// SAFETY: the decoder and Direct3D are free-threaded (the device is told to lock), COM is on for
// every thread (`Platform::load`), and `&mut self` lets in one thread at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    /// For a stream with these parameter sets (NAL units from their header byte, without start
    /// codes). The values are never converted, so their range does not matter here.
    pub fn new(sps: &[&[u8]], pps: &[&[u8]], _full_range: bool) -> Result<Self, String> {
        if sps.is_empty() || pps.is_empty() {
            return Err("no parameter sets".into());
        }
        let sets = crate::sps::checked(sps)?;
        let sps: Vec<&[u8]> = sets.iter().map(Vec::as_slice).collect();
        let platform = Platform::get()?;
        let wrong = failed("H.264 decoder");
        // SAFETY: plain calls on live objects.
        unsafe {
            let decoder: IMFTransform =
                CoCreateInstance(&CMSH264DecoderMFT, None, CLSCTX_INPROC_SERVER).map_err(&wrong)?;
            // Each picture as soon as it is in, not after the next ones.
            decoder
                .GetAttributes()
                .and_then(|a| a.SetUINT32(&MF_LOW_LATENCY, 1))
                .map_err(&wrong)?;
            let card = Card::attach(platform, &decoder).ok();
            let mut input = None;
            (platform.create_type)(&mut input).ok().map_err(&wrong)?;
            let input: IMFMediaType = input.ok_or("H.264 decoder: no type")?;
            input
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .and_then(|()| input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264))
                .and_then(|()| decoder.SetInputType(0, &input, 0))
                .map_err(&wrong)?;
            let mut this = Self {
                platform,
                decoder,
                card,
                sets: with_start_codes(&[&sps[..], pps].concat()),
                shown: Nv12 {
                    stride: 0,
                    rows: 0,
                    left: 0,
                    top: 0,
                    width: 0,
                    height: 0,
                },
                time: 0,
            };
            this.take_nv12()?;
            for message in [
                MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
                MFT_MESSAGE_NOTIFY_START_OF_STREAM,
            ] {
                this.decoder.ProcessMessage(message, 0).map_err(&wrong)?;
            }
            Ok(this)
        }
    }

    /// Whether the graphics card decodes (else the processor, by the same decoder).
    pub fn on_the_card(&self) -> bool {
        self.card.is_some()
    }

    /// Chooses NV12 among what the decoder offers for the stream, and notes where its planes are.
    fn take_nv12(&mut self) -> Result<(), String> {
        let wrong = failed("H.264 picture format");
        // SAFETY: plain calls on live objects; the blob is read into a buffer of its size.
        unsafe {
            let mut index = 0;
            let offered = loop {
                let offered = self
                    .decoder
                    .GetOutputAvailableType(0, index)
                    .map_err(&wrong)?;
                if offered.GetGUID(&MF_MT_SUBTYPE).map_err(&wrong)? == MFVideoFormat_NV12 {
                    break offered;
                }
                index += 1;
            };
            self.decoder.SetOutputType(0, &offered, 0).map_err(&wrong)?;
            // Not known yet before the first picture.
            let size = offered.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(0);
            let (width, rows) = ((size >> 32) as usize, (size & 0xffff_ffff) as usize);
            if width > MAX_SIDE || rows > MAX_SIDE {
                return Err("H.264 picture: too large".into());
            }
            let stride = offered
                .GetUINT32(&MF_MT_DEFAULT_STRIDE)
                .map_or(width, |s| s as usize);
            self.shown = Nv12 {
                stride,
                rows,
                left: 0,
                top: 0,
                width,
                height: rows,
            };
            // An MFVideoArea: left and top (fraction and whole, 16 bits each), width, height.
            let mut area = [0u8; 16];
            if offered
                .GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None)
                .is_ok()
            {
                let whole = |at: usize| usize::from(u16::from_le_bytes([area[at], area[at + 1]]));
                let side = |at: usize| {
                    u32::from_le_bytes([area[at], area[at + 1], area[at + 2], area[at + 3]])
                        as usize
                };
                let (left, top, w, h) = (whole(2), whole(6), side(8), side(12));
                if w > 0 && h > 0 && left + w <= width && top + h <= rows {
                    (self.shown.left, self.shown.top) = (left, top);
                    (self.shown.width, self.shown.height) = (w, h);
                }
            }
        }
        Ok(())
    }

    /// The picture made of these slices (NAL units, without start codes).
    pub fn decode(&mut self, nals: &[&[u8]]) -> Result<Picture, String> {
        if nals.is_empty() {
            return Err("no picture".into());
        }
        let wrong = failed("H.264 decoding");
        let mut data = std::mem::take(&mut self.sets);
        data.extend(with_start_codes(nals));
        let size = u32::try_from(data.len()).map_err(|e| e.to_string())?;
        let input = self.platform.sample(size, &data).map_err(&wrong)?;
        // SAFETY: plain calls on live objects.
        unsafe {
            input.SetSampleTime(self.time).map_err(&wrong)?;
            input.SetSampleDuration(FRAME_TIME).map_err(&wrong)?;
            self.time += FRAME_TIME;
            self.decoder.ProcessInput(0, &input, 0).map_err(&wrong)?;
        }
        // Everything that is ready is taken, so the decoder always accepts the next picture.
        let (mut last, started) = (None, Instant::now());
        loop {
            while let Some(sample) = self.output()? {
                last = Some(sample);
            }
            if last.is_some() || started.elapsed() >= PICTURE_WAIT {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let sample = last.ok_or("H.264 decoding: no picture")?;
        // SAFETY: a live sample.
        let buffer = unsafe { sample.GetBufferByIndex(0) }.map_err(&wrong)?;
        match (&mut self.card, buffer.cast::<IMFDXGIBuffer>()) {
            (Some(card), Ok(texture)) => card.read(&texture, &self.shown),
            _ => self.read(&buffer),
        }
    }

    /// The next decoded picture; `None`: the decoder wants more data.
    fn output(&mut self) -> Result<Option<IMFSample>, String> {
        let wrong = failed("H.264 decoding");
        // A stream changes its format a few times at most; a decoder that only says so is broken.
        for _ in 0..8 {
            // SAFETY: the sample and the events are taken back out of the structure, so each is
            // released once.
            let (result, sample) = unsafe {
                let info = self.decoder.GetOutputStreamInfo(0).map_err(&wrong)?;
                let own = if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 != 0 {
                    None
                } else {
                    Some(self.platform.sample(info.cbSize, &[]).map_err(&wrong)?)
                };
                let mut out = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(own),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }];
                let mut status = 0;
                let result = self.decoder.ProcessOutput(0, &mut out, &mut status);
                let [out] = out;
                drop(ManuallyDrop::into_inner(out.pEvents));
                (result, ManuallyDrop::into_inner(out.pSample))
            };
            match result {
                Ok(()) => return Ok(sample),
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => self.take_nv12()?,
                Err(e) => return Err(wrong(e)),
            }
        }
        Err("H.264 decoding: the format keeps changing".into())
    }

    /// The picture in a buffer of the processor.
    fn read(&self, buffer: &IMFMediaBuffer) -> Result<Picture, String> {
        let wrong = failed("H.264 picture");
        // SAFETY: the buffer holds `len` bytes while it is locked, and is read only then.
        let picture = unsafe {
            let (mut data, mut len) = (std::ptr::null_mut(), 0);
            buffer
                .Lock(&mut data, None, Some(&mut len))
                .map_err(&wrong)?;
            let picture = (!data.is_null())
                .then(|| {
                    self.shown
                        .picture(std::slice::from_raw_parts(data, len as usize))
                })
                .flatten();
            buffer.Unlock().map_err(&wrong)?;
            picture
        };
        picture.ok_or_else(|| "H.264 picture: without its planes".into())
    }
}
