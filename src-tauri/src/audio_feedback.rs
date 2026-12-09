use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};

static START_SOUND: &[u8] = include_bytes!("../resources/sounds/start.wav");
static STOP_SOUND: &[u8] = include_bytes!("../resources/sounds/stop.wav");

// Guard: only one sound at a time to prevent thread accumulation
static PLAYING: AtomicBool = AtomicBool::new(false);

/// Play the start beep and return once it has finished, so the caller knows when
/// the microphone stops hearing it.
pub fn play_start_sound_blocking(volume: f32) {
    if let Err(e) = play_sound_blocking(START_SOUND, volume) {
        crate::dev_log!("[AUDIO_FEEDBACK] Playback error: {}", e);
    }
}

pub fn play_stop_sound(volume: f32) {
    play_embedded_sound(STOP_SOUND, volume);
}

fn play_embedded_sound(data: &'static [u8], volume: f32) {
    // Skip if another sound is already playing
    if PLAYING
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    std::thread::spawn(move || {
        if let Err(e) = play_sound_blocking(data, volume) {
            crate::dev_log!("[AUDIO_FEEDBACK] Playback error: {}", e);
        }
        PLAYING.store(false, Ordering::SeqCst);
    });
}

fn play_sound_blocking(data: &'static [u8], volume: f32) -> Result<(), String> {
    use rodio::{Decoder, DeviceSinkBuilder, Player};

    // rodio 0.22 renamed the entry points: `OutputStream::try_default` is now
    // `DeviceSinkBuilder::open_default_sink`, and `Sink` is `Player`, connected
    // to the device's mixer rather than built from a stream handle. The handle
    // has to outlive playback — dropping it closes the device mid-sound.
    let mut device =
        DeviceSinkBuilder::open_default_sink().map_err(|e| format!("No audio output: {}", e))?;
    // It otherwise prints its own line to stderr when the sound ends; this
    // module logs through `dev_log!` or stays quiet.
    device.log_on_drop(false);

    let player = Player::connect_new(device.mixer());
    player.set_volume(volume.clamp(0.0, 1.0));

    let cursor = Cursor::new(data);
    let source = Decoder::new(cursor).map_err(|e| format!("Decode error: {}", e))?;
    player.append(source);
    player.sleep_until_end();

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_start_sound_embedded() {
        assert!(!START_SOUND.is_empty());
        assert!(START_SOUND.len() > 44); // WAV header minimum
    }

    #[test]
    fn test_stop_sound_embedded() {
        assert!(!STOP_SOUND.is_empty());
        assert!(STOP_SOUND.len() > 44);
    }
}
