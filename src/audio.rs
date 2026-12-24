use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sfx {
    Navigate,
    ShowModal,
    HideModal,
    ToggleOn,
    ToggleOff,
    Launch,
    IntoDetail,
    OutOfDetail,
    MenuFlyIn,
    MenuFlyOut,
    TabTransition,
    Activation,
    Typing,
}

struct WavSound {
    sample_rate: u32,
    channels: u16,
    samples: Vec<i16>,
}

impl WavSound {
    fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
            return None;
        }
        let mut pos = 12;
        let mut fmt_found = false;
        let mut channels = 2u16;
        let mut sample_rate = 44100u32;

        while pos + 8 <= bytes.len() {
            let chunk_id = &bytes[pos..pos + 4];
            let chunk_size = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?) as usize;
            pos += 8;

            if chunk_id == b"fmt " && chunk_size >= 16 && pos + chunk_size <= bytes.len() {
                channels = u16::from_le_bytes(bytes[pos + 2..pos + 4].try_into().ok()?);
                sample_rate = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().ok()?);
                fmt_found = true;
            } else if chunk_id == b"data" && pos + chunk_size <= bytes.len() {
                if !fmt_found {
                    return None;
                }
                let pcm_bytes = &bytes[pos..pos + chunk_size];
                let mut samples = Vec::with_capacity(pcm_bytes.len() / 2);
                for chunk in pcm_bytes.chunks_exact(2) {
                    samples.push(i16::from_le_bytes([chunk[0], chunk[1]]));
                }
                return Some(WavSound {
                    sample_rate,
                    channels,
                    samples,
                });
            }
            pos += chunk_size;
        }
        None
    }
}

/// A held direction moves every 70 ms and the click lasts 66: one per step ran together into a beep.
const NAVIGATE_EVERY: Duration = Duration::from_millis(140);

pub struct AudioEngine {
    tx: mpsc::Sender<Sfx>,
    last_navigate: Mutex<Option<Instant>>,
    enabled: AtomicBool,
}

impl AudioEngine {
    pub fn new(enabled: bool) -> Self {
        let (tx, rx) = mpsc::channel::<Sfx>();
        // std's default stack is 2 MB and the Vita commits all of it for a thread that lives as long as the app.
        // This one only parses the WAVs (on the heap) and feeds the audio port.
        let _ = std::thread::Builder::new().name("audio".into()).stack_size(256 * 1024).spawn(move || {
            let mut sounds = HashMap::new();
            load(
                &mut sounds,
                Sfx::Navigate,
                include_bytes!("../assets/sounds/deck_ui_navigation.wav"),
            );
            load(
                &mut sounds,
                Sfx::ShowModal,
                include_bytes!("../assets/sounds/deck_ui_show_modal.wav"),
            );
            load(
                &mut sounds,
                Sfx::HideModal,
                include_bytes!("../assets/sounds/deck_ui_hide_modal.wav"),
            );
            load(
                &mut sounds,
                Sfx::ToggleOn,
                include_bytes!("../assets/sounds/deck_ui_switch_toggle_on.wav"),
            );
            load(
                &mut sounds,
                Sfx::ToggleOff,
                include_bytes!("../assets/sounds/deck_ui_switch_toggle_off.wav"),
            );
            load(
                &mut sounds,
                Sfx::Launch,
                include_bytes!("../assets/sounds/deck_ui_launch_game.wav"),
            );
            load(
                &mut sounds,
                Sfx::IntoDetail,
                include_bytes!("../assets/sounds/deck_ui_into_game_detail.wav"),
            );
            load(
                &mut sounds,
                Sfx::OutOfDetail,
                include_bytes!("../assets/sounds/deck_ui_out_of_game_detail.wav"),
            );
            load(
                &mut sounds,
                Sfx::MenuFlyIn,
                include_bytes!("../assets/sounds/deck_ui_side_menu_fly_in.wav"),
            );
            load(
                &mut sounds,
                Sfx::MenuFlyOut,
                include_bytes!("../assets/sounds/deck_ui_side_menu_fly_out.wav"),
            );
            load(
                &mut sounds,
                Sfx::TabTransition,
                include_bytes!("../assets/sounds/deck_ui_tab_transition_01.wav"),
            );
            load(
                &mut sounds,
                Sfx::Activation,
                include_bytes!("../assets/sounds/deck_ui_default_activation.wav"),
            );
            load(
                &mut sounds,
                Sfx::Typing,
                include_bytes!("../assets/sounds/deck_ui_typing.wav"),
            );

            // The Vita only allows a small, slowly-reclaimed pool of hardware audio ports
            // system-wide. All bundled sound effects share the same format (48kHz mono), so
            // open one port for the app's whole lifetime instead of per-play — opening and
            // releasing a port on every single sound effect exhausts the pool after a handful
            // of plays and audio goes silent for good.
            let format = sounds
                .get(&Sfx::Navigate)
                .map(|s| (s.sample_rate, s.channels))
                .unwrap_or((48_000, 1));
            let port = open_port(format.0, format.1);

            // Holding the d-pad queues a sound every repeat tick, faster than each one plays.
            // Playing them back to back made the clicks lag far behind the cursor, so a newer
            // sound cuts the current one and anything still queued collapses to the latest.
            let mut grains = Grains::default();
            let mut next = rx.recv().ok();
            while let Some(effect) = next {
                next = match sounds.get(&effect) {
                    Some(sound) => play_sound_on_hardware(port, sound, &rx, &mut grains),
                    None => None,
                };
                if next.is_none() {
                    next = rx.recv().ok();
                }
            }
            close_port(port);
        });
        AudioEngine {
            tx,
            last_navigate: Mutex::new(None),
            enabled: AtomicBool::new(enabled),
        }
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.enabled.store(enabled, Ordering::Relaxed);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn play(&self, effect: Sfx) {
        if !self.enabled.load(Ordering::Relaxed) {
            return;
        }
        if effect == Sfx::Navigate {
            let mut last = self.last_navigate.lock().unwrap_or_else(|e| e.into_inner());
            if !navigate_due(*last, Instant::now()) {
                return;
            }
            *last = Some(Instant::now());
        }
        let _ = self.tx.send(effect);
    }
}

fn navigate_due(last: Option<Instant>, now: Instant) -> bool {
    last.is_none_or(|last| now.duration_since(last) >= NAVIGATE_EVERY)
}

fn load(map: &mut HashMap<Sfx, WavSound>, effect: Sfx, bytes: &[u8]) {
    if let Some(sound) = WavSound::parse(bytes) {
        map.insert(effect, sound);
    }
}

const GRAIN_SIZE: usize = 512;
/// The two buffers handed to the hardware in turn.
#[derive(Default)]
struct Grains {
    buffers: [Vec<i16>; 2],
    turn: usize,
}

#[cfg(target_os = "vita")]
fn open_port(sample_rate: u32, channels: u16) -> i32 {
    use vitasdk_sys::*;
    let mode = if channels == 1 {
        SCE_AUDIO_OUT_MODE_MONO
    } else {
        SCE_AUDIO_OUT_MODE_STEREO
    };
    // SAFETY: plain system call, takes no pointers.
    unsafe {
        sceAudioOutOpenPort(
            SCE_AUDIO_OUT_PORT_TYPE_MAIN,
            GRAIN_SIZE as i32,
            sample_rate as i32,
            mode as u32,
        )
    }
}

#[cfg(not(target_os = "vita"))]
fn open_port(_sample_rate: u32, _channels: u16) -> i32 {
    -1
}

#[cfg(target_os = "vita")]
fn close_port(port: i32) {
    if port >= 0 {
        // SAFETY: `port` was opened by open_port and is closed once, by the thread that owns it.
        unsafe {
            vitasdk_sys::sceAudioOutReleasePort(port);
        }
    }
}

#[cfg(not(target_os = "vita"))]
fn close_port(_port: i32) {}

/// One hardware buffer: `chunk`, then silence. `fade` takes it down to zero by the end, so a sound
/// cut short doesn't stop mid-wave, which is heard as a click.
fn fill_grain(out: &mut [i16], chunk: &[i16], fade: bool) {
    let len = out.len();
    for (i, slot) in out.iter_mut().enumerate() {
        let sample = i32::from(chunk.get(i).copied().unwrap_or(0));
        *slot = if fade { (sample * (len - 1 - i) as i32 / len as i32) as i16 } else { sample as i16 };
    }
}

#[cfg(target_os = "vita")]
fn play_sound_on_hardware(port: i32, sound: &WavSound, rx: &mpsc::Receiver<Sfx>, grains: &mut Grains) -> Option<Sfx> {
    if port < 0 {
        return rx.try_iter().last();
    }
    let sample_stride = sound.channels.max(1) as usize * GRAIN_SIZE;
    for chunk in sound.samples.chunks(sample_stride) {
        let newer = rx.try_iter().last();
        grains.turn ^= 1;
        let grain = &mut grains.buffers[grains.turn];
        grain.resize(sample_stride, 0);
        fill_grain(grain, chunk, newer.is_some());
        // SAFETY: `port` is open and `grain` holds the GRAIN_SIZE frames it was opened with. The hardware
        // may still read it after the call returns: it is only written again two calls later, and it
        // outlives the port.
        unsafe { vitasdk_sys::sceAudioOutOutput(port, grain.as_ptr() as *const _) };
        if newer.is_some() {
            return newer;
        }
    }
    None
}

#[cfg(not(target_os = "vita"))]
fn play_sound_on_hardware(_port: i32, _sound: &WavSound, rx: &mpsc::Receiver<Sfx>, _grains: &mut Grains) -> Option<Sfx> {
    rx.try_iter().last()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cut_sound_fades_to_silence_and_a_short_one_is_padded() {
        let mut out = [7i16; 4];
        fill_grain(&mut out, &[1000, 1000], false);
        assert_eq!(out, [1000, 1000, 0, 0]);
        fill_grain(&mut out, &[i16::MIN; 4], true);
        assert_eq!(out, [-24576, -16384, -8192, 0]);
    }

    #[test]
    fn a_held_direction_clicks_every_other_step() {
        let start = Instant::now();
        let mut last = None;
        let clicks = (0..10).filter(|step| {
            let now = start + Duration::from_millis(70 * step);
            let due = navigate_due(last, now);
            if due { last = Some(now); }
            due
        });
        assert_eq!(clicks.count(), 5);
    }
}
