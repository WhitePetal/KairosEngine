use kairos_asset::Handle;
use kira::{Tween, sound::static_sound::StaticSoundHandle};

use crate::audio::{AudioAsset, AudioState};
use kairos_ecs::component::Component;

#[derive(Component)]
pub struct BackgroundAudio {
    pub audio: Handle<AudioAsset>,
    pub handle: Option<StaticSoundHandle>,
    pub state: AudioState,
    pub auto_play: bool,
}

impl BackgroundAudio {
    pub fn new(audio: Handle<AudioAsset>, auto_play: bool) -> Self {
        Self {
            audio,
            handle: None,
            state: AudioState::Created,
            auto_play,
        }
    }
}

impl BackgroundAudio {
    /// Stop the track that is playing (if any) and put the state machine back
    /// at `Created`, so the next driver update starts the track again from its
    /// start. The editor's stop/play reset uses this to restart the demo BGM.
    pub fn restart(&mut self) {
        if let Some(mut handle) = self.handle.take() {
            // Dropping a kira handle does not stop its sound; ask explicitly.
            handle.stop(Tween::default());
        }
        self.state = AudioState::Created;
    }
}
