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
    sync::OnceLock,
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

    fn frame(&self, w: f64, h: f64) -> Result<Image> {
        let scale = (1280. / w).min(720. / h).min(1.);
        let size = [
            (w * scale).round().clamp(1., 1280.) as u32,
            (h * scale).round().clamp(1., 720.) as u32,
        ];
        let mut dimensions = size.map(|n| n as c_int);
        let mut stride = size[0] as usize * 4;
        let mut pixels = vec![0u8; stride * size[1] as usize];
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
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel[3] = 255;
        }
        Ok(Image::new(size, pixels))
    }
}
