//! Minimal libmpv 2 client.h and render.h bindings. Load on first play so the
//! rest of the app (including the browser host) works without a media runtime.
use super::Playback;
use anyhow::{Context, Result, bail, ensure};
use figleaf::Image;
use libloading::Library;
use std::{
    ffi::{CStr, CString, c_char, c_int, c_void},
    path::Path,
    ptr::{null, null_mut},
    sync::{Arc, OnceLock},
};

type Handle = *mut c_void;
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    tag: u64,
    data: Handle,
}
#[repr(C)]
struct Property {
    name: *const c_char,
    format: c_int,
    data: Handle,
}
#[repr(C)]
struct Param(c_int, Handle);

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    option: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    observe: unsafe extern "C" fn(Handle, u64, *const c_char, c_int) -> c_int,
    command: unsafe extern "C" fn(Handle, u64, *const *const c_char) -> c_int,
    event: unsafe extern "C" fn(Handle, f64) -> *const Event,
    renderer: unsafe extern "C" fn(*mut Handle, Handle, *mut Param) -> c_int,
    update: unsafe extern "C" fn(Handle) -> u64,
    render: unsafe extern "C" fn(Handle, *mut Param) -> c_int,
    free: unsafe extern "C" fn(Handle),
    destroy: unsafe extern "C" fn(Handle),
    _library: Library,
}
impl Api {
    fn load() -> Result<&'static Self> {
        static API: OnceLock<Api> = OnceLock::new();
        if let Some(api) = API.get() {
            return Ok(api);
        }
        // SAFETY: Load only the versioned Homebrew library. Its C entry points
        // have the signatures above and the library outlives every player.
        unsafe {
            let lib = [
                "/opt/homebrew/lib/libmpv.2.dylib",
                "/usr/local/lib/libmpv.2.dylib",
            ]
            .into_iter()
            .find_map(|path| Library::new(path).ok())
            .context("Install mpv with Homebrew for inline playback, or use Open.")?;
            let api = Self {
                create: *lib.get(b"mpv_create")?,
                option: *lib.get(b"mpv_set_option_string")?,
                initialize: *lib.get(b"mpv_initialize")?,
                observe: *lib.get(b"mpv_observe_property")?,
                command: *lib.get(b"mpv_command_async")?,
                event: *lib.get(b"mpv_wait_event")?,
                renderer: *lib.get(b"mpv_render_context_create")?,
                update: *lib.get(b"mpv_render_context_update")?,
                render: *lib.get(b"mpv_render_context_render")?,
                free: *lib.get(b"mpv_render_context_free")?,
                destroy: *lib.get(b"mpv_terminate_destroy")?,
                _library: lib,
            };
            Ok(API.get_or_init(|| api))
        }
    }
}

pub(super) struct Decoder {
    api: &'static Api,
    client: Handle,
    renderer: Handle,
    display: [f64; 2],
    frames: FrameBuffers,
}
impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: Single worker owns both. Free accepts a null renderer.
        unsafe {
            (self.api.free)(self.renderer);
            (self.api.destroy)(self.client);
        }
    }
}

const FLAG: c_int = 3;
const DOUBLE: c_int = 5;
const FAILED: &str = "Couldn’t play this file here. Try Open.";

impl Decoder {
    pub fn open(path: &Path, silent: bool, paused: bool) -> Result<Self> {
        ensure!(path.is_file(), "The movie has been moved or deleted.");
        let path = CString::new(std::path::absolute(path)?.as_os_str().as_encoded_bytes())?;
        let api = Api::load()?;
        // SAFETY: All strings and parameter lists live through their calls.
        // Install the software renderer before loading any media.
        unsafe {
            let client = (api.create)();
            ensure!(!client.is_null(), FAILED);
            let mut decoder = Self {
                api,
                client,
                renderer: null_mut(),
                display: [0.; 2],
                frames: FrameBuffers::default(),
            };
            for (key, value) in [
                (c"config", c"no"),
                (c"load-scripts", c"no"),
                (c"ytdl", c"no"),
                (c"access-references", c"no"),
                (c"autoload-files", c"no"),
                (c"vo", c"libmpv"),
                (c"osc", c"no"),
                (c"osd-level", c"0"),
                (c"keep-open", c"yes"),
                (c"mute", c"yes"),
                (c"pause", if paused { c"yes" } else { c"no" }),
                (c"hwdec", c"videotoolbox-copy"),
                (c"ao", if silent { c"null" } else { c"coreaudio" }),
            ] {
                ensure!(
                    (api.option)(client, key.as_ptr(), value.as_ptr()) >= 0,
                    FAILED
                );
            }
            // The preview is capped at 720p. Avoid waking a conversion worker
            // per core. Older builds without zimg keep their default scaler.
            let _ = (api.option)(client, c"zimg-threads".as_ptr(), c"1".as_ptr());
            ensure!((api.initialize)(client) >= 0, FAILED);
            let mut params = [
                Param(1, c"sw".as_ptr().cast_mut().cast()),
                Param(0, null_mut()),
            ];
            ensure!(
                (api.renderer)(&mut decoder.renderer, client, params.as_mut_ptr()) >= 0,
                FAILED
            );
            for (tag, key, format) in [
                (1, c"time-pos", DOUBLE),
                (2, c"duration", DOUBLE),
                (3, c"pause", FLAG),
                (4, c"mute", FLAG),
                (5, c"eof-reached", FLAG),
                (6, c"dwidth", DOUBLE),
                (7, c"dheight", DOUBLE),
                (8, c"container-fps", DOUBLE),
            ] {
                ensure!(
                    (api.observe)(client, tag, key.as_ptr(), format) >= 0,
                    FAILED
                );
            }
            decoder.command(&[c"loadfile", &path])?;
            Ok(decoder)
        }
    }

    pub fn command(&self, args: &[&CStr]) -> Result<()> {
        let mut args: Vec<_> = args.iter().map(|s| s.as_ptr()).collect();
        args.push(null());
        // SAFETY: mpv copies the null-terminated arguments before returning.
        ensure!(
            unsafe { (self.api.command)(self.client, 0, args.as_ptr()) } >= 0,
            FAILED
        );
        Ok(())
    }

    pub fn poll(&mut self, state: &mut Playback) -> Result<bool> {
        let mut changed = false;
        loop {
            // SAFETY: mpv owns the event until the next poll. Only dereference
            // a property value when its returned type agrees with the tag.
            unsafe {
                let e = &*(self.api.event)(self.client, 0.);
                match e.id {
                    0 => break,
                    5 if e.error < 0 => bail!(FAILED), // command reply
                    1 | 7 => bail!(FAILED),            // shutdown or load failure (keep-open)
                    8 => state.ready = true,
                    22 => {
                        let p = &*e.data.cast::<Property>();
                        match (e.tag, p.format) {
                            (1, DOUBLE) => state.position = *p.data.cast::<f64>(),
                            (2, DOUBLE) => state.duration = *p.data.cast::<f64>(),
                            (3, FLAG) => state.paused = *p.data.cast::<c_int>() != 0,
                            (4, FLAG) => state.muted = *p.data.cast::<c_int>() != 0,
                            (5, FLAG) => state.ended = *p.data.cast::<c_int>() != 0,
                            (8, DOUBLE) => state.fps = *p.data.cast::<f64>(),
                            (6 | 7, DOUBLE) => {
                                self.display[e.tag as usize - 6] = *p.data.cast::<f64>()
                            }
                            _ => continue,
                        }
                    }
                    _ => continue,
                }
            }
            changed = true;
        }
        // Wait for display dimensions before consuming the first frame notification.
        let [w, h] = self.display;
        // SAFETY: only this worker uses the render context.
        if w > 0. && h > 0. && unsafe { (self.api.update)(self.renderer) } & 1 != 0 {
            state.frame = Some(self.frame(w, h)?);
            changed = true;
        }
        Ok(changed)
    }

    fn frame(&mut self, w: f64, h: f64) -> Result<Image> {
        let scale = (1280. / w).min(720. / h).min(1.);
        let size = [
            (w * scale).round().clamp(1., 1280.) as u32,
            (h * scale).round().clamp(1., 720.) as u32,
        ];
        let mut dimensions = size.map(|n| n as c_int);
        let mut stride = size[0] as usize * 4;
        let buffer = self.frames.acquire(stride * size[1] as usize);
        let pixels = Arc::get_mut(buffer).expect("exclusive decoder buffer");
        ensure!(pixels.as_ptr().cast::<u32>().is_aligned(), FAILED);
        // MPV_RENDER_PARAM_SW_SIZE, SW_FORMAT, SW_STRIDE and SW_POINTER.
        let mut params = [
            Param(17, dimensions.as_mut_ptr().cast()),
            Param(18, c"rgb0".as_ptr().cast_mut().cast()),
            Param(19, (&raw mut stride).cast()),
            Param(20, pixels.as_mut_ptr().cast()),
            Param(0, null_mut()),
        ];
        // SAFETY: synchronous write to height complete four-byte-aligned rows.
        ensure!(
            unsafe { (self.api.render)(self.renderer, params.as_mut_ptr()) } >= 0,
            FAILED
        );
        set_opaque(pixels);
        Ok(Image::new(size, buffer.clone()))
    }
}

// The decoder, latest-frame mailbox and renderer can hold different frames.
// Only write to storage that has no readers. Never block the decoder if a
// consumer keeps a snapshot longer than usual.
#[derive(Default)]
struct FrameBuffers {
    slots: [Option<Arc<[u8]>>; 3],
}

impl FrameBuffers {
    fn acquire(&mut self, len: usize) -> &mut Arc<[u8]> {
        for index in 0..self.slots.len() {
            if let Some(slot) = &mut self.slots[index]
                && slot.len() == len
                && Arc::get_mut(slot).is_some()
            {
                self.slots.swap(index, 0);
                return self.slots[0].as_mut().unwrap();
            }
        }
        self.slots.rotate_right(1);
        // SAFETY: zero is valid for every u8, including rgb0 padding.
        self.slots[0].insert(unsafe { Arc::<[u8]>::new_zeroed_slice(len).assume_init() })
    }
}

fn set_opaque(pixels: &mut [u8]) {
    // mpv leaves the fourth byte unspecified. Only read the RGB channels.
    for pixel in pixels.as_chunks_mut::<4>().0 {
        *pixel = [pixel[0], pixel[1], pixel[2], 255];
    }
}

#[test]
fn frame_storage_reuses_only_released_images() {
    let mut pool = FrameBuffers::default();
    let mut held = Vec::new();
    for n in 0..5 {
        let slot = pool.acquire(3 * 5 * 4);
        let bytes = Arc::get_mut(slot).unwrap();
        bytes.fill(n);
        set_opaque(bytes);
        held.push(slot.clone());
    }
    for (n, bytes) in held.iter().enumerate() {
        let n = n as u8;
        assert_eq!(&**bytes, [n, n, n, 255].repeat(15));
    }
    let last = held.pop().unwrap();
    let address = last.as_ptr();
    drop(last);
    assert_eq!(pool.acquire(60).as_ptr(), address);
    assert_eq!(pool.acquire(4).len(), 4);
}
