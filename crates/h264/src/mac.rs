//! VideoToolbox: the Mac's media engine, or Apple's software decoder where there is none.

use std::ffi::c_void;
use std::ptr::{NonNull, null, null_mut};
use std::sync::{Mutex, PoisonError};

use objc2_core_foundation::{CFBoolean, CFDictionary, CFNumber, CFRetained, CFString, CFType};
use objc2_core_media::{
    CMBlockBuffer, CMFormatDescription, CMSampleBuffer, CMTime,
    CMVideoFormatDescriptionCreateFromH264ParameterSets, kCMBlockBufferAssureMemoryNowFlag,
};
use objc2_core_video::{
    CVImageBuffer, CVPixelBuffer, CVPixelBufferGetBaseAddressOfPlane,
    CVPixelBufferGetBytesPerRowOfPlane, CVPixelBufferGetHeight, CVPixelBufferGetHeightOfPlane,
    CVPixelBufferGetPixelFormatType, CVPixelBufferGetPlaneCount, CVPixelBufferGetWidth,
    CVPixelBufferGetWidthOfPlane, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelFormatType_420YpCbCr8BiPlanarFullRange,
    kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
};
use objc2_video_toolbox::{
    VTDecodeFrameFlags, VTDecodeInfoFlags, VTDecompressionOutputCallbackRecord,
    VTDecompressionSession, VTSessionCopyProperty,
    kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
    kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
};

use crate::{Picture, clip};

/// Where the callback leaves the picture.
type Slot = Mutex<Option<CFRetained<CVImageBuffer>>>;

pub fn works() -> bool {
    clip::decodes(Decoder::new).is_ok()
}

pub struct Decoder {
    session: CFRetained<VTDecompressionSession>,
    format: CFRetained<CMFormatDescription>,
    /// What the buffers must hold: the planes below are read as this format.
    pixels: u32,
    /// Boxed: the session keeps its address.
    slot: Box<Slot>,
}

// SAFETY: the session and the format may be used from any thread, one at a time (`&mut self`);
// the slot is a mutex.
unsafe impl Send for Decoder {}

fn check(status: i32, what: &str) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("{what}: {status}"))
    }
}

/// Takes over a `Create` function's result.
fn created<T: objc2_core_foundation::Type>(p: *mut T, what: &str) -> Result<CFRetained<T>, String> {
    let p = NonNull::new(p).ok_or_else(|| format!("{what}: nothing"))?;
    // SAFETY: the caller passes what a `Create` function returned, owned by us once.
    Ok(unsafe { CFRetained::from_raw(p) })
}

unsafe extern "C-unwind" fn output(
    slot: *mut c_void,
    _: *mut c_void,
    status: i32,
    _: VTDecodeInfoFlags,
    image: *mut CVImageBuffer,
    _: CMTime,
    _: CMTime,
) {
    let image = NonNull::new(image).filter(|_| status == 0);
    // SAFETY: `slot` is the decoder's box, alive until the session is invalidated; the picture
    // is valid for the call and retained to outlive it.
    unsafe {
        let slot = &*slot.cast::<Slot>();
        *slot.lock().unwrap_or_else(PoisonError::into_inner) = image.map(|i| CFRetained::retain(i));
    }
}

impl Decoder {
    /// For a stream with these parameter sets (NAL units from their header byte, without start
    /// codes). `full_range`: what they say about the values, so that none are converted.
    pub fn new(sps: &[&[u8]], pps: &[&[u8]], full_range: bool) -> Result<Self, String> {
        let sets: Vec<&[u8]> = sps.iter().chain(pps).copied().collect();
        let mut pointers = Vec::with_capacity(sets.len());
        let mut sizes = Vec::with_capacity(sets.len());
        for set in &sets {
            pointers.push(NonNull::from(*set).cast::<u8>());
            sizes.push(set.len());
        }
        let (Some(pointer), Some(size)) = (
            NonNull::new(pointers.as_mut_ptr()),
            NonNull::new(sizes.as_mut_ptr()),
        ) else {
            return Err("no parameter sets".into());
        };
        if sps.is_empty() || pps.is_empty() {
            return Err("no parameter sets".into());
        }
        for set in sps {
            crate::sps::check(set)?;
        }
        let mut format: *const CMFormatDescription = null();
        // SAFETY: both arrays have `sets.len()` entries that point to live slices, which are
        // copied; 4 is the length prefix `decode` writes.
        let status = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                None,
                sets.len(),
                pointer,
                size,
                4,
                NonNull::from(&mut format),
            )
        };
        check(status, "H.264 parameter sets")?;
        let format = created(format.cast_mut(), "H.264 parameter sets")?;

        let pixels = if full_range {
            kCVPixelFormatType_420YpCbCr8BiPlanarFullRange
        } else {
            kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        };
        // SAFETY: constant strings of the frameworks.
        let (pixel_format, hardware) = unsafe {
            (
                kCVPixelBufferPixelFormatTypeKey,
                kVTVideoDecoderSpecification_EnableHardwareAcceleratedVideoDecoder,
            )
        };
        let number = CFNumber::new_i32(pixels as i32);
        let wanted = CFDictionary::<CFString, CFNumber>::from_slices(&[pixel_format], &[&number]);
        let spec =
            CFDictionary::<CFString, CFBoolean>::from_slices(&[hardware], &[CFBoolean::new(true)]);
        let slot: Box<Slot> = Box::new(Mutex::new(None));
        let callback = VTDecompressionOutputCallbackRecord {
            decompressionOutputCallback: Some(output),
            decompressionOutputRefCon: (&raw const *slot).cast_mut().cast(),
        };
        let mut session: *mut VTDecompressionSession = null_mut();
        // SAFETY: the dictionaries hold the types these keys ask for; the callback record is
        // copied, and its slot lives until `drop` invalidates the session.
        let status = unsafe {
            VTDecompressionSession::create(
                None,
                &format,
                Some(spec.as_opaque()),
                Some(wanted.as_opaque()),
                &raw const callback,
                NonNull::from(&mut session),
            )
        };
        check(status, "H.264 decoder")?;
        Ok(Self {
            session: created(session, "H.264 decoder")?,
            format,
            pixels,
            slot,
        })
    }

    /// Whether the graphics card decodes (else the processor, by Apple's decoder).
    pub fn on_the_card(&self) -> bool {
        let mut value: *mut CFBoolean = null_mut();
        let session: &CFType = self.session.as_ref();
        // SAFETY: this property is a CFBoolean, returned owned.
        let status = unsafe {
            VTSessionCopyProperty(
                session,
                kVTDecompressionPropertyKey_UsingHardwareAcceleratedVideoDecoder,
                None,
                (&raw mut value).cast(),
            )
        };
        status == 0 && created(value, "property").is_ok_and(|v| v.as_bool())
    }

    /// The picture made of these slices (NAL units, without start codes).
    pub fn decode(&mut self, nals: &[&[u8]]) -> Result<Picture, String> {
        let mut data = Vec::with_capacity(nals.iter().map(|n| n.len() + 4).sum());
        for nal in nals {
            let len = u32::try_from(nal.len()).map_err(|e| e.to_string())?;
            data.extend(len.to_be_bytes());
            data.extend(*nal);
        }
        let Some(bytes) = NonNull::new(data.as_mut_ptr()).filter(|_| !data.is_empty()) else {
            return Err("no picture".into());
        };
        let mut block: *mut CMBlockBuffer = null_mut();
        // SAFETY: no memory is passed in: the buffer makes its own `data.len()` bytes now.
        let status = unsafe {
            CMBlockBuffer::create_with_memory_block(
                None,
                null_mut(),
                data.len(),
                None,
                null(),
                0,
                data.len(),
                kCMBlockBufferAssureMemoryNowFlag,
                NonNull::from(&mut block),
            )
        };
        check(status, "H.264 data")?;
        let block = created(block, "H.264 data")?;
        // SAFETY: copies `data.len()` bytes into the buffer of that size.
        let status =
            unsafe { CMBlockBuffer::replace_data_bytes(bytes.cast(), &block, 0, data.len()) };
        check(status, "H.264 data")?;
        let mut sample: *mut CMSampleBuffer = null_mut();
        let size = data.len();
        // SAFETY: one sample with one size and no timing, all valid for the call.
        let status = unsafe {
            CMSampleBuffer::create_ready(
                None,
                Some(&block),
                Some(&self.format),
                1,
                0,
                null(),
                1,
                &raw const size,
                NonNull::from(&mut sample),
            )
        };
        check(status, "H.264 sample")?;
        let sample = created(sample, "H.264 sample")?;

        self.take();
        // SAFETY: no flags: the callback has run when this returns; nothing else is passed.
        let status = unsafe {
            self.session
                .decode_frame(&sample, VTDecodeFrameFlags::empty(), null_mut(), null_mut())
        };
        let image = self.take();
        check(status, "H.264 decoding")?;
        let image = image.ok_or("H.264 decoding: no picture")?;
        picture(&image, self.pixels)
    }

    fn take(&self) -> Option<CFRetained<CVImageBuffer>> {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: after both calls the session calls back no more, so the slot may go.
        unsafe {
            self.session.wait_for_asynchronous_frames();
            self.session.invalidate();
        }
    }
}

/// Copies the planes out: luma, then U and V in turns.
fn picture(image: &CVPixelBuffer, pixels: u32) -> Result<Picture, String> {
    if CVPixelBufferGetPixelFormatType(image) != pixels || CVPixelBufferGetPlaneCount(image) != 2 {
        return Err("H.264 decoding: another picture format".into());
    }
    let (width, height) = (CVPixelBufferGetWidth(image), CVPixelBufferGetHeight(image));
    let (half_width, half_height) = (width.div_ceil(2), height.div_ceil(2));
    let mut p = Picture {
        width,
        height,
        y: Vec::with_capacity(width * height),
        u: Vec::with_capacity(half_width * half_height),
        v: Vec::with_capacity(half_width * half_height),
    };
    // SAFETY: unlocked below, on every path.
    let status = unsafe { CVPixelBufferLockBaseAddress(image, CVPixelBufferLockFlags::ReadOnly) };
    check(status, "H.264 picture")?;
    let ok = rows(image, 0, width, height, |row| p.y.extend(row))
        && rows(image, 1, half_width * 2, half_height, |row| {
            p.u.extend(row.iter().step_by(2));
            p.v.extend(row.iter().skip(1).step_by(2));
        });
    // SAFETY: locked above with the same flags.
    unsafe { CVPixelBufferUnlockBaseAddress(image, CVPixelBufferLockFlags::ReadOnly) };
    if ok {
        Ok(p)
    } else {
        Err("H.264 decoding: a picture without its planes".into())
    }
}

/// Each row of a plane of the locked `image`, `bytes` long; `false` if the plane is smaller.
fn rows(
    image: &CVPixelBuffer,
    plane: usize,
    bytes: usize,
    count: usize,
    mut each: impl FnMut(&[u8]),
) -> bool {
    let base = CVPixelBufferGetBaseAddressOfPlane(image, plane).cast::<u8>();
    let stride = CVPixelBufferGetBytesPerRowOfPlane(image, plane);
    let unit = plane + 1; // the second plane holds pairs
    if base.is_null()
        || stride < bytes
        || CVPixelBufferGetWidthOfPlane(image, plane) * unit < bytes
        || CVPixelBufferGetHeightOfPlane(image, plane) < count
    {
        return false;
    }
    for row in 0..count {
        // SAFETY: the plane has at least `count` rows of `stride` bytes, and `bytes` is less.
        each(unsafe { std::slice::from_raw_parts(base.add(row * stride), bytes) });
    }
    true
}
