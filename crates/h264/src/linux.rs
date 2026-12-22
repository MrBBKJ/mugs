//! GStreamer, where the system has it: its decoders that use the graphics card (VA-API, NVIDIA,
//! V4L2). Loaded at run time, so the program needs nothing more to start, and nothing of H.264
//! comes with it. A decoder on the processor is not used: the other RDP codecs do that job.

use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
use std::marker::PhantomData;
use std::path::Path;
use std::ptr::{NonNull, null_mut};
use std::sync::OnceLock;

use libloading::{Library, Symbol};

use crate::{MAX_SIDE, Missing, Nv12, Picture, clip, with_start_codes};

/// The decoders tried, best first, set to give each picture at once. GStreamer lists one only
/// when the card and its driver can do H.264. A setting it does not know refuses that line, so
/// older versions fall through to the plain one.
const DECODERS: [&str; 7] = [
    "vah264dec compliance=flexible",
    "vah264dec",
    "nvh264dec max-display-delay=0",
    "nvh264dec",
    "v4l2slh264dec compliance=flexible",
    "v4l2slh264dec",
    "vaapih264dec low-latency=true",
];

/// The longest wait for one picture, in nanoseconds.
const WAIT: u64 = 500_000_000;

const STATE_NULL: c_int = 1;
const STATE_PLAYING: c_int = 4;

/// The first decoder that does the test clip right.
fn working() -> Option<&'static str> {
    static FOUND: OnceLock<Option<&str>> = OnceLock::new();
    *FOUND.get_or_init(|| {
        DECODERS
            .into_iter()
            .find(|name| clip::decodes(|sps, pps, _| Decoder::with(name, sps, pps)).is_ok())
    })
}

pub fn works() -> bool {
    working().is_some()
}

/// Each graphics card here and whether GStreamer has its plugin: "va" for Intel and AMD,
/// "nvcodec" for NVIDIA.
pub fn cards() -> Vec<(&'static str, bool)> {
    let has = |plugin| Gst::get().is_ok_and(|gst| gst.has_plugin(plugin));
    makers(
        Path::new("/sys/class/drm"),
        // Made by NVIDIA's own driver, which the plugin needs.
        Path::new("/dev/nvidiactl").exists(),
    )
    .into_iter()
    .map(|maker| {
        let plugin = if maker == "nvidia" { c"nvcodec" } else { c"va" };
        (maker, has(plugin))
    })
    .collect()
}

/// The plugin of a graphics card that is here, if GStreamer does not have it. A plugin that is
/// there and still gives no decoder means the card or its driver has none: nothing to say then.
pub fn missing() -> Option<Missing> {
    let cards = cards();
    let lacks = |nvidia: bool| {
        cards
            .iter()
            .any(|&(maker, plugin)| (maker == "nvidia") == nvidia && !plugin)
    };
    if lacks(false) {
        return Some(Missing::Va);
    }
    lacks(true).then_some(Missing::Nvidia)
}

/// Who made each card listed in this folder. NVIDIA's only with its own driver (nouveau cannot
/// use the plugin).
fn makers(drm: &Path, nvidia_driver: bool) -> Vec<&'static str> {
    let mut nodes: Vec<_> = std::fs::read_dir(drm)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|card| card.file_name().as_encoded_bytes().starts_with(b"renderD"))
        .collect();
    nodes.sort_by_key(|card| card.file_name());
    let mut makers: Vec<_> = nodes
        .iter()
        .filter_map(|card| std::fs::read_to_string(card.path().join("device/vendor")).ok())
        .filter_map(|vendor| match vendor.trim() {
            "0x8086" => Some("intel"),
            "0x1002" => Some("amd"),
            "0x10de" if nvidia_driver => Some("nvidia"),
            _ => None,
        })
        .collect();
    // Its driver without a render node (no kernel mode setting) still decodes.
    if nvidia_driver && !makers.contains(&"nvidia") {
        makers.push("nvidia");
    }
    makers
}

/// The functions used, from the libraries they keep loaded.
struct Gst {
    parse_launch: unsafe extern "C" fn(*const c_char, *mut *mut c_void) -> *mut c_void,
    error_free: unsafe extern "C" fn(*mut c_void),
    by_name: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
    set_state: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    get_bus: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    flush_bus: unsafe extern "C" fn(*mut c_void, c_int),
    object_unref: unsafe extern "C" fn(*mut c_void),
    mini_unref: unsafe extern "C" fn(*mut c_void),
    buffer_new: unsafe extern "C" fn(*mut c_void, usize, *mut c_void) -> *mut c_void,
    buffer_fill: unsafe extern "C" fn(*mut c_void, usize, *const c_void, usize) -> usize,
    buffer_size: unsafe extern "C" fn(*mut c_void) -> usize,
    buffer_extract: unsafe extern "C" fn(*mut c_void, usize, *mut c_void, usize) -> usize,
    sample_buffer: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    sample_caps: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    caps_structure: unsafe extern "C" fn(*const c_void, c_uint) -> *mut c_void,
    structure_int: unsafe extern "C" fn(*const c_void, *const c_char, *mut c_int) -> c_int,
    push: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
    pull: unsafe extern "C" fn(*mut c_void, u64) -> *mut c_void,
    registry: unsafe extern "C" fn() -> *mut c_void,
    find_plugin: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
}

impl Gst {
    /// Loaded and started once, for as long as the program runs.
    fn get() -> Result<&'static Self, String> {
        static GST: OnceLock<Result<Gst, String>> = OnceLock::new();
        GST.get_or_init(|| Self::load().map_err(|e| format!("GStreamer: {e}")))
            .as_ref()
            .map_err(Clone::clone)
    }

    fn load() -> Result<Self, libloading::Error> {
        /// The function `name`, with the signature of the field it goes to.
        ///
        /// # Safety
        /// `T` is the signature GStreamer documents for `name`.
        unsafe fn find<T: Copy + 'static>(
            lib: &'static Library,
            name: &CStr,
        ) -> Result<T, libloading::Error> {
            // SAFETY: promised by the caller; the library is never unloaded.
            unsafe { lib.get(name).map(|f: Symbol<'static, T>| *f) }
        }

        type Init =
            unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char, *mut *mut c_void) -> c_int;
        // SAFETY: the system's own libraries, with the functions as they document them (the same
        // in all of GStreamer 1.x); `init` allows no arguments and no place for the error.
        unsafe {
            let core: &'static Library =
                Box::leak(Box::new(Library::new("libgstreamer-1.0.so.0")?));
            let app: &'static Library = Box::leak(Box::new(Library::new("libgstapp-1.0.so.0")?));
            // A failure shows when no pipeline can be made.
            find::<Init>(core, c"gst_init_check")?(null_mut(), null_mut(), null_mut());
            Ok(Self {
                parse_launch: find(core, c"gst_parse_launch")?,
                error_free: find(core, c"g_error_free")?,
                by_name: find(core, c"gst_bin_get_by_name")?,
                set_state: find(core, c"gst_element_set_state")?,
                get_bus: find(core, c"gst_element_get_bus")?,
                flush_bus: find(core, c"gst_bus_set_flushing")?,
                object_unref: find(core, c"gst_object_unref")?,
                mini_unref: find(core, c"gst_mini_object_unref")?,
                buffer_new: find(core, c"gst_buffer_new_allocate")?,
                buffer_fill: find(core, c"gst_buffer_fill")?,
                buffer_size: find(core, c"gst_buffer_get_size")?,
                buffer_extract: find(core, c"gst_buffer_extract")?,
                sample_buffer: find(core, c"gst_sample_get_buffer")?,
                sample_caps: find(core, c"gst_sample_get_caps")?,
                caps_structure: find(core, c"gst_caps_get_structure")?,
                structure_int: find(core, c"gst_structure_get_int")?,
                push: find(app, c"gst_app_src_push_buffer")?,
                pull: find(app, c"gst_app_sink_try_pull_sample")?,
                registry: find(core, c"gst_registry_get")?,
                find_plugin: find(core, c"gst_registry_find_plugin")?,
            })
        }
    }

    fn has_plugin(&self, name: &CStr) -> bool {
        // SAFETY: the registry lives as long as GStreamer; the plugin returned is owned by us.
        Owned::new(
            unsafe { (self.find_plugin)((self.registry)(), name.as_ptr()) },
            self.object_unref,
        )
        .is_some()
    }
}

/// An owned reference to a GStreamer object (elements) or mini object (samples).
struct Owned<'a> {
    object: NonNull<c_void>,
    unref: unsafe extern "C" fn(*mut c_void),
    _gst: PhantomData<&'a Gst>,
}

impl Owned<'_> {
    fn new(object: *mut c_void, unref: unsafe extern "C" fn(*mut c_void)) -> Option<Self> {
        Some(Self {
            object: NonNull::new(object)?,
            unref,
            _gst: PhantomData,
        })
    }

    fn ptr(&self) -> *mut c_void {
        self.object.as_ptr()
    }
}

impl Drop for Owned<'_> {
    fn drop(&mut self) {
        // SAFETY: the one reference this value owns.
        unsafe { (self.unref)(self.ptr()) }
    }
}

pub struct Decoder {
    gst: &'static Gst,
    input: Owned<'static>,
    output: Owned<'static>,
    pipeline: Owned<'static>,
    /// The parameter sets with start codes, until they went in with the first picture.
    sets: Vec<u8>,
}

// SAFETY: GStreamer's objects may be used from any thread; `&mut self` lets in one at a time.
unsafe impl Send for Decoder {}

impl Decoder {
    /// For a stream with these parameter sets (NAL units from their header byte, without start
    /// codes). The values are never converted, so their range does not matter here.
    pub fn new(sps: &[&[u8]], pps: &[&[u8]], _full_range: bool) -> Result<Self, String> {
        Self::with(working().ok_or("no H.264 decoder")?, sps, pps)
    }

    /// `decoder`: how a pipeline names it, with its settings.
    fn with(decoder: &str, sps: &[&[u8]], pps: &[&[u8]]) -> Result<Self, String> {
        if sps.is_empty() || pps.is_empty() {
            return Err("no parameter sets".into());
        }
        let sets = crate::sps::checked(sps)?;
        let sps: Vec<&[u8]> = sets.iter().map(Vec::as_slice).collect();
        let gst = Gst::get()?;
        let line = CString::new(format!(
            "appsrc name=in is-live=true format=time do-timestamp=true \
             caps=video/x-h264,stream-format=byte-stream,alignment=au \
             ! h264parse ! {decoder} ! video/x-raw,format=NV12 \
             ! appsink name=out sync=false max-buffers=4"
        ))
        .map_err(|e| e.to_string())?;
        // SAFETY: live strings and objects; each object returned is owned once, as documented.
        unsafe {
            let mut error = null_mut();
            let pipeline = Owned::new(
                (gst.parse_launch)(line.as_ptr(), &mut error),
                gst.object_unref,
            );
            if !error.is_null() {
                (gst.error_free)(error);
                return Err(format!("GStreamer: no {decoder}"));
            }
            let pipeline = pipeline.ok_or("GStreamer: no pipeline")?;
            let named = |name: &CStr| {
                Owned::new(
                    (gst.by_name)(pipeline.ptr(), name.as_ptr()),
                    gst.object_unref,
                )
                .ok_or("GStreamer: no pipeline")
            };
            let this = Self {
                gst,
                input: named(c"in")?,
                output: named(c"out")?,
                pipeline,
                sets: with_start_codes(&[&sps[..], pps].concat()),
            };
            if (gst.set_state)(this.pipeline.ptr(), STATE_PLAYING) == 0 {
                return Err(format!("GStreamer: {decoder} does not start"));
            }
            // Nobody reads its messages, so it must not keep them.
            if let Some(bus) = Owned::new((gst.get_bus)(this.pipeline.ptr()), gst.object_unref) {
                (gst.flush_bus)(bus.ptr(), 1);
            }
            Ok(this)
        }
    }

    /// Only decoders that use the card are tried.
    pub fn on_the_card(&self) -> bool {
        true
    }

    /// The picture made of these slices (NAL units, without start codes).
    pub fn decode(&mut self, nals: &[&[u8]]) -> Result<Picture, String> {
        if nals.is_empty() {
            return Err("no picture".into());
        }
        let mut data = std::mem::take(&mut self.sets);
        data.extend(with_start_codes(nals));
        // One that came too late belongs to an earlier call.
        while self.pull(0).is_some() {}
        // SAFETY: the buffer is as long as `data`, which is copied; `push` takes it over.
        unsafe {
            let buffer = (self.gst.buffer_new)(null_mut(), data.len(), null_mut());
            if buffer.is_null() {
                return Err("GStreamer: no memory".into());
            }
            (self.gst.buffer_fill)(buffer, 0, data.as_ptr().cast(), data.len());
            if (self.gst.push)(self.input.ptr(), buffer) != 0 {
                return Err("H.264 decoding: stopped".into());
            }
        }
        let sample = self.pull(WAIT).ok_or("H.264 decoding: no picture")?;
        self.picture(&sample)
            .ok_or_else(|| "H.264 picture: without its planes".into())
    }

    fn pull(&self, wait: u64) -> Option<Owned<'static>> {
        // SAFETY: a live element; the sample returned is owned by us.
        Owned::new(
            unsafe { (self.gst.pull)(self.output.ptr(), wait) },
            self.gst.mini_unref,
        )
    }

    fn picture(&self, sample: &Owned) -> Option<Picture> {
        let gst = self.gst;
        // SAFETY: the buffer and the caps belong to the live sample; no more than the vector's
        // length is copied into it.
        unsafe {
            let caps = (gst.sample_caps)(sample.ptr());
            let buffer = (gst.sample_buffer)(sample.ptr());
            if caps.is_null() || buffer.is_null() {
                return None;
            }
            let format = (gst.caps_structure)(caps, 0);
            if format.is_null() {
                return None;
            }
            let side = |name: &CStr| {
                let mut value = 0;
                ((gst.structure_int)(format, name.as_ptr(), &mut value) != 0)
                    .then(|| usize::try_from(value).ok())
                    .flatten()
                    .filter(|&n| n <= MAX_SIDE)
            };
            let (width, height) = (side(c"width")?, side(c"height")?);
            // GStreamer's plain layout. An element may use another only when the next one says it
            // understands that, which appsink does not; then the size differs too.
            let (stride, rows) = (width.next_multiple_of(4), height.next_multiple_of(2));
            let size = stride * rows / 2 * 3;
            if (gst.buffer_size)(buffer) != size {
                return None;
            }
            let mut data = vec![0u8; size];
            if (gst.buffer_extract)(buffer, 0, data.as_mut_ptr().cast(), size) != size {
                return None;
            }
            Nv12 {
                stride,
                rows,
                left: 0,
                top: 0,
                width,
                height,
            }
            .picture(&data)
        }
    }
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: a live pipeline; its threads have ended when this returns.
        unsafe { (self.gst.set_state)(self.pipeline.ptr(), STATE_NULL) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_plugin_is_told_from_one_that_is_there() {
        if let Ok(gst) = Gst::get() {
            assert!(!gst.has_plugin(c"no-such-plugin"));
            // Part of GStreamer itself.
            assert!(gst.has_plugin(c"staticelements") || gst.has_plugin(c"coreelements"));
        }
        let drm = std::env::temp_dir().join(format!("mugs-drm-{}", std::process::id()));
        for (card, vendor) in [("card0", "0x8086"), ("renderD128", "0x1af4")] {
            let device = drm.join(card).join("device");
            std::fs::create_dir_all(&device).unwrap();
            std::fs::write(device.join("vendor"), format!("{vendor}\n")).unwrap();
        }
        assert!(makers(&drm, false).is_empty(), "a virtual card");
        std::fs::write(drm.join("renderD128/device/vendor"), "0x1002\n").unwrap();
        assert_eq!(makers(&drm, false), ["amd"]);
        // Two cards, two entries; NVIDIA's counts only with its own driver.
        let second = drm.join("renderD129/device");
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(second.join("vendor"), "0x10de\n").unwrap();
        assert_eq!(makers(&drm, false), ["amd"]);
        assert_eq!(makers(&drm, true), ["amd", "nvidia"]);
        std::fs::remove_dir_all(&drm).unwrap();
        assert!(makers(&drm, false).is_empty(), "no cards");
        assert_eq!(makers(&drm, true), ["nvidia"]);
    }

    /// The way through GStreamer, with a decoder on the processor: a test machine has no card.
    #[test]
    fn gstreamer_gives_each_picture_at_once_and_exact() {
        const PROCESSOR: &str = "avdec_h264 max-threads=1 ! videoconvert";
        let make = |sps: &[&[u8]], pps: &[&[u8]], _| Decoder::with(PROCESSOR, sps, pps);
        if let Err(e) = make(&clip::of(7), &clip::of(8), false) {
            assert!(std::env::var_os("MUGS_TEST_H264").is_none(), "{e}");
            eprintln!("skipped, not installed: {e}");
            return;
        }
        let mut d = clip::decodes(make).unwrap();
        assert!(d.decode(&[]).is_err());
        let _ = d.decode(&[&[0x65, 0xff, 0xff, 0xff, 0x80]]);
        let p = d.decode(&clip::frames()[0]).unwrap();
        assert_eq!((p.width, p.height), (128, 96));
        assert!(Decoder::with("no-such-decoder", &clip::of(7), &clip::of(8)).is_err());
    }
}
