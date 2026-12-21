use std::{io::Cursor, path::PathBuf, time::Duration};

use kairos_asset::project::{AssetRef, ProjectAssetType};
use kairos_asset::{
    Asset, AssetLoader, AssetWorldExt, LoadContext, Reader, VisitAssetDependencies,
};
use kairos_ecs::error::KairosError;
use kairos_ecs::world::World;
use kairos_tasks::ConditionalSendFuture;
use kira::{
    Decibels, Panning, PlaybackRate, StartTime, Tween, Value,
    sound::{
        EndPosition, PlaybackPosition, Region,
        static_sound::{StaticSoundData, StaticSoundSettings},
    },
};
use serde::{Deserialize, Serialize};

mod serialize;

#[derive(Debug, Serialize, Deserialize)]
pub struct SerializedAudioAsset {
    pub source_path: PathBuf,
    pub audio_asset_settings: SerializedAudioAssetSettings,
}

/// A `.audio` document that points at a source asset by durable reference.
#[derive(Debug, Serialize, Deserialize)]
pub struct AudioAssetDocument {
    /// The raw audio source asset (`.ogg` / `.wav`).
    pub source: AssetRef,
    /// Playback settings applied after decoding.
    #[serde(default)]
    pub audio_asset_settings: SerializedAudioAssetSettings,
}

/// Old path-based `.audio` documents and the new reference form share one
/// loader while the old editor is retired.
#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum AudioDocument {
    Referenced(AudioAssetDocument),
    Legacy(SerializedAudioAsset),
}

/// Serializable settings for an AudioAsset.
/// These mirror the runtime [`StaticSoundSettings`] plus sample rate and slice info.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerializedAudioAssetSettings {
    pub sample_rate: u32,
    pub reverse: bool,
    /// Volume in decibels. 0.0 = identity (no change).
    pub volume: f32,
    /// Playback rate factor. 1.0 = normal speed.
    pub playback_rate: f64,
    /// Panning value. 0.0 = center, -1.0 = hard left, 1.0 = hard right.
    pub panning: f32,
    /// Loop region start in seconds, if any.
    pub loop_start_seconds: Option<f64>,
    /// Loop region end in seconds, if any.
    pub loop_end_seconds: Option<f64>,
    /// Start position in seconds. 0.0 = beginning.
    pub start_position_seconds: f64,
    /// Fade-in duration in seconds, if any.
    pub fade_in_seconds: Option<f64>,
    /// Slice start frame index, if the audio is sliced.
    pub slice_start: Option<usize>,
    /// Slice end frame index, if the audio is sliced.
    pub slice_end: Option<usize>,
}

impl Default for SerializedAudioAssetSettings {
    fn default() -> Self {
        Self {
            sample_rate: 44100,
            reverse: false,
            volume: 0.0,
            playback_rate: 1.0,
            panning: 0.0,
            loop_start_seconds: None,
            loop_end_seconds: None,
            start_position_seconds: 0.0,
            fade_in_seconds: None,
            slice_start: None,
            slice_end: None,
        }
    }
}

impl SerializedAudioAssetSettings {
    /// Extract settings from a [`StaticSoundData`].
    pub fn from_static_sound_data(data: &StaticSoundData) -> Self {
        let settings = &data.settings;
        let volume = match &settings.volume {
            Value::Fixed(db) => db.0,
            _ => 0.0, // Non-fixed values default to identity for serialization
        };
        let playback_rate = match &settings.playback_rate {
            Value::Fixed(rate) => rate.0,
            _ => 1.0,
        };
        let panning = match &settings.panning {
            Value::Fixed(pan) => pan.0,
            _ => 0.0,
        };
        let loop_region = settings.loop_region.map(|region| {
            let start = match region.start {
                PlaybackPosition::Seconds(s) => s,
                PlaybackPosition::Samples(n) => n as f64 / data.sample_rate as f64,
            };
            let end = match region.end {
                EndPosition::EndOfAudio => data.duration().as_secs_f64(),
                EndPosition::Custom(pos) => match pos {
                    PlaybackPosition::Seconds(s) => s,
                    PlaybackPosition::Samples(n) => n as f64 / data.sample_rate as f64,
                },
            };
            (start, end)
        });
        let start_position_seconds = match settings.start_position {
            PlaybackPosition::Seconds(s) => s,
            PlaybackPosition::Samples(n) => n as f64 / data.sample_rate as f64,
        };
        let fade_in_seconds = settings
            .fade_in_tween
            .map(|tween| tween.duration.as_secs_f64());

        Self {
            sample_rate: data.sample_rate,
            reverse: settings.reverse,
            volume,
            playback_rate,
            panning,
            loop_start_seconds: loop_region.map(|(s, _)| s),
            loop_end_seconds: loop_region.map(|(_, e)| e),
            start_position_seconds,
            fade_in_seconds,
            slice_start: data.slice.map(|(s, _)| s),
            slice_end: data.slice.map(|(_, e)| e),
        }
    }

    /// Apply these settings to a [`StaticSoundData`], returning a new one.
    pub fn apply_to_static_sound_data(&self, mut data: StaticSoundData) -> StaticSoundData {
        data.sample_rate = self.sample_rate;
        data.settings = StaticSoundSettings {
            start_time: StartTime::Immediate,
            start_position: PlaybackPosition::Seconds(self.start_position_seconds),
            loop_region: {
                if let (Some(start), Some(end)) = (self.loop_start_seconds, self.loop_end_seconds) {
                    Some(Region {
                        start: PlaybackPosition::Seconds(start),
                        end: EndPosition::Custom(PlaybackPosition::Seconds(end)),
                    })
                } else if let Some(start) = self.loop_start_seconds {
                    Some(Region {
                        start: PlaybackPosition::Seconds(start),
                        end: EndPosition::EndOfAudio,
                    })
                } else {
                    None
                }
            },
            reverse: self.reverse,
            volume: Value::Fixed(Decibels(self.volume)),
            playback_rate: Value::Fixed(PlaybackRate(self.playback_rate)),
            panning: Value::Fixed(Panning(self.panning)),
            fade_in_tween: self.fade_in_seconds.map(|secs| Tween {
                duration: Duration::from_secs_f64(secs),
                ..Default::default()
            }),
        };
        data.slice = match (self.slice_start, self.slice_end) {
            (Some(start), Some(end)) => Some((start, end)),
            _ => None,
        };
        data
    }
}

/// An audio asset: the decoded runtime sound data.
#[derive(Debug, Clone)]
pub struct AudioAsset {
    pub sound_data: StaticSoundData,
}

impl Asset for AudioAsset {}
impl ProjectAssetType for AudioAsset {
    const PROJECT_ASSET_TYPE: &'static str = "audio";
}
impl VisitAssetDependencies for AudioAsset {}

/// The raw bytes of a source audio file (`.ogg` or `.wav`).
///
/// This is a project asset of type `audio_source`; a `.audio` document's
/// settings refer to it through an [`AssetRef`]. The source bytes are a loader
/// input, not the playback asset itself.
#[derive(Debug, Clone)]
pub struct AudioSource {
    /// The original encoded audio bytes.
    pub bytes: Vec<u8>,
}

impl Asset for AudioSource {}
impl ProjectAssetType for AudioSource {
    const PROJECT_ASSET_TYPE: &'static str = "audio_source";
}
impl VisitAssetDependencies for AudioSource {}

/// Loads a source audio file's bytes for a `.audio` document.
#[derive(Debug)]
pub struct AudioSourceLoader;

impl AssetLoader for AudioSourceLoader {
    type Asset = AudioSource;
    type Settings = ();
    type Error = KairosError;

    fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        _load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<AudioSource, KairosError>> {
        async move {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            Ok(AudioSource { bytes })
        }
    }

    fn extensions(&self) -> &[&str] {
        &["ogg", "wav"]
    }
}

/// How many audio slots [`Assets<AudioAsset>`](kairos_asset::Assets)
/// preallocates. Carried over from the legacy stack's `AUDIO_ASSETS_CAPACITY`.
pub const AUDIO_ASSETS_CAPACITY: usize = 512;

/// Loads a `.audio` descriptor and the source audio it names into a runtime
/// [`AudioAsset`].
///
/// The descriptor is TOML naming a source [`AssetRef`] plus the settings
/// applied to the decoded sound; the source is decoded with kira into a
/// [`StaticSoundData`]. The source asset's bytes are read as an immediate
/// loader dependency through the project resolver. A legacy `source_path`
/// document still loads for the old editor's compatibility path.
#[derive(Debug)]
pub struct AudioAssetLoader;

impl AssetLoader for AudioAssetLoader {
    type Asset = AudioAsset;
    type Settings = ();
    type Error = KairosError;

    fn load(
        &self,
        reader: &mut dyn Reader,
        _settings: &(),
        load_context: &mut LoadContext,
    ) -> impl ConditionalSendFuture<Output = Result<AudioAsset, KairosError>> {
        async move {
            let mut toml_bytes = Vec::new();
            reader.read_to_end(&mut toml_bytes).await?;
            let document: AudioDocument = toml::from_slice(&toml_bytes)?;
            let (source_bytes, settings) = match document {
                AudioDocument::Referenced(document) => {
                    let path = load_context
                        .resolve_ref_path::<AudioSource>(document.source)
                        .map_err(|error| KairosError::error(error.to_string()))?;
                    let source = load_context
                        .load_builder()
                        .load_value::<AudioSource>(path)
                        .await
                        .map_err(|error| KairosError::error(error.to_string()))?;
                    (source.take().bytes, document.audio_asset_settings)
                }
                AudioDocument::Legacy(serialized) => {
                    let source_bytes =
                        async_fs::read(&serialized.source_path)
                            .await
                            .map_err(|error| {
                                KairosError::error(format!(
                                    "AudioAsset: failed to read source '{}': {error}",
                                    serialized.source_path.display()
                                ))
                            })?;
                    (source_bytes, serialized.audio_asset_settings)
                }
            };
            let sound_data = StaticSoundData::from_cursor(Cursor::new(source_bytes))?;
            let sound_data = settings.apply_to_static_sound_data(sound_data);

            Ok(AudioAsset { sound_data })
        }
    }

    fn extensions(&self) -> &[&str] {
        &["audio"]
    }
}

/// Registers the [`AudioAsset`] asset and its [`AudioAssetLoader`] with the core.
///
/// Must run after [`kairos_asset::install`], which creates the
/// `AssetServer` and the `AssetStages` this reads.
pub fn install(world: &mut World) {
    world.init_asset_with_capacity::<AudioAsset>(AUDIO_ASSETS_CAPACITY);
    world.init_asset::<AudioSource>();
    world.register_asset_loader(AudioSourceLoader);
    world.register_asset_loader(AudioAssetLoader);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioState {
    Created,
    WaitLoading,
    Playing,
    Paused,
    Completed,
}

#[cfg(test)]
mod test {
    use std::{path::PathBuf, sync::Arc, thread, time::Duration};

    use kairos_asset::import::AssetGuid;
    use kairos_asset::meta::{AssetAction, AssetMeta, AssetMetaDyn};
    use kairos_asset::project::{
        AssetCatalog, AssetRef, AssetTypeId, MissingAsset, ProjectAssetResolver, ProjectRecord,
        project_record_path,
    };
    use kairos_asset::{AssetOptions, AssetServer, Assets, install};
    use kairos_ecs::schedule::ScheduleLabel;
    use kairos_ecs::world::World;

    use super::{
        AudioAsset, AudioAssetDocument, AudioAssetLoader, AudioSourceLoader, SerializedAudioAsset,
        SerializedAudioAssetSettings, install as install_audio,
    };
    use crate::audio_ext::pcm::wav_bytes;

    struct TempProjectResolver {
        catalog: AssetCatalog,
        prefix: PathBuf,
    }

    impl ProjectAssetResolver for TempProjectResolver {
        fn resolve_asset_ref(
            &self,
            reference: AssetRef,
            asset_type: &AssetTypeId,
        ) -> Result<PathBuf, MissingAsset> {
            self.catalog
                .resolve_as(reference, asset_type)
                .map(|asset| self.prefix.join(&asset.path))
        }
    }

    /// The three ad-hoc stages the asset drivers are installed into.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct Tracking;

    impl ScheduleLabel for Tracking {
        fn dyn_clone(&self) -> Box<dyn ScheduleLabel> {
            Box::new(*self)
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct Events;

    impl ScheduleLabel for Events {
        fn dyn_clone(&self) -> Box<dyn ScheduleLabel> {
            Box::new(*self)
        }
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    struct Boot;

    impl ScheduleLabel for Boot {
        fn dyn_clone(&self) -> Box<dyn ScheduleLabel> {
            Box::new(*self)
        }
    }

    /// A `.audio` descriptor load through the core lands its decoded sound data
    /// in `Assets<AudioAsset>`.
    #[test]
    fn audio_asset_loads_through_the_core() {
        let dir = tempfile::Builder::new()
            .tempdir_in(".")
            .expect("a temp dir in the cwd");
        let source_path = dir.path().join("Probe.wav");
        std::fs::write(&source_path, wav_bytes(&[0.0, 0.5, -0.5, 0.0], 44100))
            .expect("write the source audio");

        let descriptor_path = dir.path().join("Probe.audio");
        let mut settings = SerializedAudioAssetSettings::default();
        settings.sample_rate = 22050;
        let descriptor = SerializedAudioAsset {
            source_path,
            audio_asset_settings: settings,
        };
        std::fs::write(
            &descriptor_path,
            toml::to_string(&descriptor).expect("serialize the audio descriptor"),
        )
        .expect("write the audio descriptor");

        let cwd = std::env::current_dir().expect("the cwd");
        let rel_path = descriptor_path
            .strip_prefix(&cwd)
            .expect("the temp dir is under the cwd")
            .to_path_buf();

        let mut world = World::new();
        install(&mut world, AssetOptions::new(Tracking, Events, Boot));
        install_audio(&mut world);

        let handle = world.resource::<AssetServer>().load::<AudioAsset>(rel_path);

        // The loader runs on the io task pool, so pump the tracking stage until
        // its result reaches the store.
        let mut sample_rate = None;
        for _ in 0..200 {
            world.run_schedule(Tracking);
            if let Some(audio) = world.resource::<Assets<AudioAsset>>().get(handle.id()) {
                sample_rate = Some(audio.sound_data.sample_rate);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }

        assert_eq!(sample_rate, Some(22050));
    }

    /// The project form: `.audio` points at an `audio_source` asset by GUID and
    /// the source bytes load through the asset server, not `async_fs`.
    #[test]
    fn audio_asset_source_reference_loads_through_the_project_catalog() {
        let dir = tempfile::Builder::new()
            .tempdir_in(".")
            .expect("a temp dir in the cwd");
        let cwd = std::env::current_dir().expect("the cwd");

        let source_path = dir.path().join("Probe.wav");
        std::fs::write(&source_path, wav_bytes(&[0.0, 0.5, -0.5, 0.0], 44100)).unwrap();
        let source_guid = AssetGuid::new();
        let source_meta = AssetMeta::<AudioSourceLoader, ()>::new(AssetAction::Load {
            loader: kairos_asset::loader_name::<AudioSourceLoader>().to_owned(),
            settings: (),
        })
        .with_project_record(ProjectRecord::for_asset(
            source_guid,
            AssetTypeId::new("audio_source"),
        ));
        std::fs::write(
            project_record_path(&source_path),
            AssetMetaDyn::serialize(&source_meta),
        )
        .unwrap();

        let descriptor_path = dir.path().join("Probe.audio");
        let descriptor_guid = AssetGuid::new();
        let descriptor_meta = AssetMeta::<AudioAssetLoader, ()>::new(AssetAction::Load {
            loader: kairos_asset::loader_name::<AudioAssetLoader>().to_owned(),
            settings: (),
        })
        .with_project_record(ProjectRecord::for_asset(
            descriptor_guid,
            AssetTypeId::new("audio"),
        ));
        std::fs::write(
            project_record_path(&descriptor_path),
            AssetMetaDyn::serialize(&descriptor_meta),
        )
        .unwrap();
        let descriptor = AudioAssetDocument {
            source: AssetRef::new(source_guid),
            audio_asset_settings: SerializedAudioAssetSettings {
                sample_rate: 22050,
                ..Default::default()
            },
        };
        std::fs::write(&descriptor_path, toml::to_string(&descriptor).unwrap()).unwrap();

        let mut world = World::new();
        install(&mut world, AssetOptions::new(Tracking, Events, Boot));
        install_audio(&mut world);
        let catalog = AssetCatalog::load(dir.path()).unwrap();
        let prefix = dir.path().strip_prefix(&cwd).unwrap().to_path_buf();
        world
            .resource::<AssetServer>()
            .set_project_asset_resolver(Arc::new(TempProjectResolver { catalog, prefix }));
        let handle = world
            .resource::<AssetServer>()
            .try_load_ref::<AudioAsset>(AssetRef::new(descriptor_guid))
            .unwrap();

        let mut sample_rate = None;
        for _ in 0..200 {
            world.run_schedule(Tracking);
            if let Some(audio) = world.resource::<Assets<AudioAsset>>().get(handle.id()) {
                sample_rate = Some(audio.sound_data.sample_rate);
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(sample_rate, Some(22050));
    }
}
