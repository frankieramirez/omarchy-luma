//! Native Wayland screen capture via `zwlr_screencopy_manager_v1` + reused POSIX `memfd` SHM.
//!
//! Captures frames directly from the Wayland compositor (Hyprland, Sway, River, etc.)
//! without spawning subprocesses, then stride-samples a compact 48x27 RGB grid directly
//! from the mapped shared-memory buffer.

use rustix::event::{PollFd, PollFlags, poll};
use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow};
use memmap2::Mmap;
use rustix::fs::{MemfdFlags, ftruncate, memfd_create};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_output, wl_registry, wl_shm, wl_shm_pool,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

use crate::color::RgbGrid;

const SAMPLE_W: u32 = 48;
const SAMPLE_H: u32 = 27;

struct OutputEntry {
    global: u32,
    output: wl_output::WlOutput,
    name: Option<String>,
}

struct ShmCache {
    _fd: OwnedFd,
    mmap: Mmap,
    pool: wl_shm_pool::WlShmPool,
    buffer: wl_buffer::WlBuffer,
    width: u32,
    height: u32,
    stride: u32,
    format: wl_shm::Format,
}

#[derive(Default)]
struct FrameState {
    format: Option<wl_shm::Format>,
    width: u32,
    height: u32,
    stride: u32,
    buffer_done: bool,
    ready: bool,
    failed: bool,
    y_invert: bool,
}

struct WaylandState {
    synced: bool,
    shm: Option<wl_shm::WlShm>,
    screencopy: Option<ZwlrScreencopyManagerV1>,
    outputs: Vec<OutputEntry>,
    frame: FrameState,
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        (): &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::GlobalRemove { name } = event {
            state.outputs.retain(|o| o.global != name);
        }
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_shm" => {
                    state.shm =
                        Some(registry.bind::<wl_shm::WlShm, _, _>(name, version.min(1), qh, ()));
                }
                "zwlr_screencopy_manager_v1" => {
                    state.screencopy = Some(registry.bind::<ZwlrScreencopyManagerV1, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    ));
                }
                "wl_output" => {
                    let idx = name as usize;
                    let out =
                        registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, idx);
                    state.outputs.push(OutputEntry {
                        global: name,
                        output: out,
                        name: None,
                    });
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_shm::WlShm, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_shm::WlShm,
        _event: wl_shm::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_shm_pool::WlShmPool,
        _event: wl_shm_pool::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_buffer::WlBuffer,
        _event: wl_buffer::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, usize> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event
            && let Some(entry) = state.outputs.iter_mut().find(|o| o.global as usize == *idx)
        {
            entry.name = Some(name);
        }
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, ()> for WaylandState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrScreencopyManagerV1,
        _event: wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        (): &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format: WEnum::Value(fmt),
                width,
                height,
                stride,
            } => {
                // Prefer 32-bit RGB formats
                let is_preferred = matches!(
                    fmt,
                    wl_shm::Format::Xrgb8888
                        | wl_shm::Format::Argb8888
                        | wl_shm::Format::Xbgr8888
                        | wl_shm::Format::Abgr8888
                );
                if is_preferred {
                    state.frame.format = Some(fmt);
                    state.frame.width = width;
                    state.frame.height = height;
                    state.frame.stride = stride;
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                state.frame.buffer_done = true;
            }
            zwlr_screencopy_frame_v1::Event::Flags {
                flags: WEnum::Value(f),
            } => {
                state.frame.y_invert = f.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                state.frame.ready = true;
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                state.frame.failed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        (): &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        state.synced = true;
    }
}

fn dispatch_until(
    queue: &mut EventQueue<WaylandState>,
    state: &mut WaylandState,
    done: impl Fn(&WaylandState) -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        queue.dispatch_pending(state)?;
        if done(state) {
            return Ok(());
        }
        queue.flush()?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        anyhow::ensure!(!remaining.is_zero(), "Wayland capture timed out");
        if let Some(guard) = queue.prepare_read() {
            let fd = guard.connection_fd();
            let mut fds = [PollFd::new(&fd, PollFlags::IN)];
            if poll(&mut fds, remaining.as_millis() as i32)? > 0 {
                guard.read()?;
            }
        }
    }
}

// Interleave matching sample positions so Top and Center select the same
// relative region on every monitor, including differently sized monitors.
fn combine_outputs(frames: &[RgbGrid]) -> RgbGrid {
    let mut pixels = Vec::with_capacity(frames.len() * frames[0].pixels.len());
    for i in (0..frames[0].pixels.len()).step_by(3) {
        for grid in frames {
            pixels.extend_from_slice(&grid.pixels[i..i + 3]);
        }
    }
    RgbGrid {
        width: SAMPLE_W * frames.len() as u32,
        height: SAMPLE_H,
        pixels,
    }
}

pub struct WaylandCapturer {
    _conn: Connection,
    queue: EventQueue<WaylandState>,
    state: WaylandState,
    shm_cache: Option<ShmCache>,
}

impl WaylandCapturer {
    pub fn connect() -> Result<Self> {
        let conn = Connection::connect_to_env().context("failed to connect to Wayland display")?;
        let mut queue = conn.new_event_queue();
        let qh = queue.handle();
        let display = conn.display();
        let _registry = display.get_registry(&qh, ());

        let mut state = WaylandState {
            synced: false,
            shm: None,
            screencopy: None,
            outputs: Vec::new(),
            frame: FrameState::default(),
        };

        // First roundtrip binds globals; second receives wl_output.name events.
        for _ in 0..2 {
            state.synced = false;
            display.sync(&qh, ());
            dispatch_until(&mut queue, &mut state, |s| s.synced)?;
        }

        if state.shm.is_none() {
            return Err(anyhow!("Wayland compositor does not expose wl_shm"));
        }
        if state.screencopy.is_none() {
            return Err(anyhow!(
                "Wayland compositor does not expose zwlr_screencopy_manager_v1"
            ));
        }
        if state.outputs.is_empty() {
            return Err(anyhow!("no wl_output found"));
        }

        Ok(Self {
            _conn: conn,
            queue,
            state,
            shm_cache: None,
        })
    }

    pub fn capture(&mut self, output_name: Option<&str>) -> Result<RgbGrid> {
        self.queue.dispatch_pending(&mut self.state)?;
        let outputs: Vec<_> = self
            .state
            .outputs
            .iter()
            .filter(|o| output_name.is_none() || o.name.as_deref() == output_name)
            .map(|o| o.output.clone())
            .collect();
        let (first, rest) = outputs
            .split_first()
            .ok_or_else(|| anyhow!("Requested Wayland output is unavailable"))?;
        let first = self.capture_output(first)?;
        if rest.is_empty() {
            return Ok(first);
        }
        let mut frames = vec![first];
        for output in rest {
            frames.push(self.capture_output(output)?);
        }
        Ok(combine_outputs(&frames))
    }

    fn capture_output(&mut self, output: &wl_output::WlOutput) -> Result<RgbGrid> {
        let mgr = self
            .state
            .screencopy
            .as_ref()
            .ok_or_else(|| anyhow!("screencopy manager missing"))?
            .clone();
        let shm = self
            .state
            .shm
            .as_ref()
            .ok_or_else(|| anyhow!("wl_shm missing"))?
            .clone();

        let qh = self.queue.handle();
        self.state.frame = FrameState::default();
        let frame = mgr.capture_output(0, output, &qh, ());

        // Wait for buffer requirements (Buffer + BufferDone in v3, or Buffer in v1/v2)
        let needs_done = mgr.version() >= 3;
        dispatch_until(&mut self.queue, &mut self.state, |s| {
            s.frame.failed
                || if needs_done {
                    s.frame.buffer_done
                } else {
                    s.frame.format.is_some()
                }
        })?;
        if self.state.frame.failed {
            frame.destroy();
            return Err(anyhow!("screencopy frame failed before copy"));
        }

        let fmt = self
            .state
            .frame
            .format
            .ok_or_else(|| anyhow!("compositor sent no supported SHM format"))?;
        let w = self.state.frame.width;
        let h = self.state.frame.height;
        let stride = self.state.frame.stride;
        if w == 0 || h == 0 || stride == 0 {
            frame.destroy();
            return Err(anyhow!("invalid screencopy dimensions {w}x{h}"));
        }

        // Reuse SHM buffer if dimensions & format match
        let need_alloc = match self.shm_cache.as_ref() {
            Some(c) => c.width != w || c.height != h || c.stride != stride || c.format != fmt,
            None => true,
        };
        if need_alloc {
            if let Some(old) = self.shm_cache.take() {
                old.buffer.destroy();
                old.pool.destroy();
            }
            let size = (stride as usize) * (h as usize);
            let fd = memfd_create("luma-screencopy", MemfdFlags::CLOEXEC)
                .context("memfd_create failed")?;
            ftruncate(&fd, size as u64).context("ftruncate failed")?;
            // SAFETY: memfd is freshly created, sized to `size`, and read only after the
            // Wayland compositor signals `Ready` on the single active screencopy frame.
            let mmap = unsafe { Mmap::map(&fd).context("mmap failed")? };
            let pool = shm.create_pool(fd.as_fd(), size as i32, &qh, ());
            let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, fmt, &qh, ());
            self.shm_cache = Some(ShmCache {
                _fd: fd,
                mmap,
                pool,
                buffer,
                width: w,
                height: h,
                stride,
                format: fmt,
            });
        }

        let cache = self.shm_cache.as_ref().expect("SHM cache initialized");
        frame.copy(&cache.buffer);

        dispatch_until(&mut self.queue, &mut self.state, |s| {
            s.frame.ready || s.frame.failed
        })?;
        frame.destroy();

        if self.state.frame.failed {
            return Err(anyhow!("Wayland screencopy frame copy failed"));
        }

        let grid = sample_shm_to_grid(&cache.mmap, w, h, stride, fmt, self.state.frame.y_invert);
        Ok(grid)
    }
}

/// Stride-sample a full Wayland SHM buffer directly into a 48x27 RGB grid.
fn sample_shm_to_grid(
    buf: &[u8],
    w: u32,
    h: u32,
    stride: u32,
    format: wl_shm::Format,
    y_invert: bool,
) -> RgbGrid {
    let mut pixels = Vec::with_capacity((SAMPLE_W * SAMPLE_H * 3) as usize);
    let stride_usize = stride as usize;
    let is_bgr = matches!(format, wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888);

    for sy in 0..SAMPLE_H {
        let mut src_y = ((u64::from(sy) * u64::from(h)) / u64::from(SAMPLE_H)) as u32;
        if y_invert {
            src_y = h.saturating_sub(1).saturating_sub(src_y);
        }
        let row_off = (src_y as usize) * stride_usize;
        for sx in 0..SAMPLE_W {
            let src_x = ((u64::from(sx) * u64::from(w)) / u64::from(SAMPLE_W)) as u32;
            let off = row_off + (src_x as usize) * 4;
            if off + 3 < buf.len() {
                if is_bgr {
                    // Little-endian XRGB8888 / ARGB8888 -> [B, G, R, A/X]
                    pixels.push(buf[off + 2]);
                    pixels.push(buf[off + 1]);
                    pixels.push(buf[off]);
                } else {
                    // Little-endian XBGR8888 / ABGR8888 -> [R, G, B, A/X]
                    pixels.push(buf[off]);
                    pixels.push(buf[off + 1]);
                    pixels.push(buf[off + 2]);
                }
            } else {
                pixels.extend_from_slice(&[0, 0, 0]);
            }
        }
    }

    RgbGrid {
        width: SAMPLE_W,
        height: SAMPLE_H,
        pixels,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combined_grid_preserves_each_monitors_relative_sample_positions() {
        let grid = |monitor| RgbGrid {
            width: SAMPLE_W,
            height: SAMPLE_H,
            pixels: (0..SAMPLE_H)
                .flat_map(|y| (0..SAMPLE_W).flat_map(move |x| [monitor, x as u8, y as u8]))
                .collect(),
        };
        let combined = combine_outputs(&[grid(1), grid(2)]);
        assert_eq!((combined.width, combined.height), (SAMPLE_W * 2, SAMPLE_H));
        for y in 0..SAMPLE_H {
            for x in 0..SAMPLE_W {
                let i = ((y * SAMPLE_W + x) * 6) as usize;
                assert_eq!(
                    combined.pixels[i..i + 6],
                    [1, x as u8, y as u8, 2, x as u8, y as u8]
                );
            }
        }
    }
}
