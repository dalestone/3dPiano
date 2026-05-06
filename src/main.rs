use bevy::{
    app::AppExit,
    core_pipeline::tonemapping::Tonemapping,
    prelude::*,
    render::view::screenshot::{Screenshot, save_to_disk},
};
use midly::{MetaMessage, MidiMessage, Smf, Timing, TrackEventKind};
use rodio::{OutputStream, OutputStreamHandle, Sink, Source};
use std::{
    collections::HashSet,
    env,
    f32::consts::TAU,
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

const FIRST_MIDI: u8 = 21; // A0
const LAST_MIDI: u8 = 108; // C8

const WHITE_KEY_COUNT: usize = 52;
const WHITE_KEY_WIDTH: f32 = 0.44;
const WHITE_KEY_HEIGHT: f32 = 0.16;
const WHITE_KEY_DEPTH: f32 = 4.8;
const WHITE_KEY_GAP: f32 = 0.018;

const BLACK_KEY_WIDTH: f32 = 0.27;
const BLACK_KEY_HEIGHT: f32 = 0.28;
const BLACK_KEY_DEPTH: f32 = 3.05;
const BLACK_KEY_Z_OFFSET: f32 = -0.875;

const CAMERA_TARGET: Vec3 = Vec3::new(0.0, 0.12, 0.0);
const MAX_CAMERA_RADIUS: f32 = 32.0;

fn main() {
    let mut app = App::new();

    if let Some(path) = screenshot_arg() {
        app.insert_resource(AutoScreenshot {
            path,
            frames_until_capture: 30,
            requested: false,
        });
    }

    app.insert_resource(ClearColor(Color::srgb(0.035, 0.04, 0.046)))
        .add_plugins(DefaultPlugins.set(WindowPlugin {
            primary_window: Some(Window {
                title: "3D Piano Keyboard".to_string(),
                resolution: (1500.0, 900.0).into(),
                resizable: true,
                ..default()
            }),
            ..default()
        }))
        .init_resource::<MidiPlayback>()
        .add_systems(Startup, (init_audio, setup).chain())
        .add_systems(
            Update,
            (
                control_camera,
                handle_midi_drop,
                control_midi_playback,
                update_midi_playback,
                animate_pressed_keys,
                update_midi_tab,
                auto_screenshot,
            )
                .chain(),
        )
        .run();
}

#[derive(Component)]
struct OrbitCamera {
    yaw: f32,
    pitch: f32,
    radius: f32,
}

#[derive(Component)]
struct PianoKey {
    midi: u8,
    is_black: bool,
    rest_y: f32,
}

#[derive(Resource)]
struct PianoMaterials {
    white: Handle<StandardMaterial>,
    white_pressed: Handle<StandardMaterial>,
    black: Handle<StandardMaterial>,
    black_pressed: Handle<StandardMaterial>,
}

#[derive(Resource)]
struct AutoScreenshot {
    path: PathBuf,
    frames_until_capture: u32,
    requested: bool,
}

struct AudioOutput {
    _stream: OutputStream,
    handle: OutputStreamHandle,
}

impl AudioOutput {
    fn new() -> Result<Self, String> {
        let (_stream, handle) = OutputStream::try_default().map_err(|error| error.to_string())?;
        Ok(Self { _stream, handle })
    }

    fn play_note(&self, midi: u8) {
        let Ok(sink) = Sink::try_new(&self.handle) else {
            return;
        };

        sink.append(PianoTone::new(midi));
        sink.detach();
    }
}

struct PianoTone {
    midi: u8,
    sample_rate: u32,
    sample: u32,
    total_samples: u32,
}

impl PianoTone {
    fn new(midi: u8) -> Self {
        let sample_rate = 44_100;
        Self {
            midi,
            sample_rate,
            sample: 0,
            total_samples: sample_rate,
        }
    }
}

impl Iterator for PianoTone {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.sample >= self.total_samples {
            return None;
        }

        let t = self.sample as f32 / self.sample_rate as f32;
        let frequency = 440.0 * 2.0_f32.powf((self.midi as f32 - 69.0) / 12.0);
        let attack = (t / 0.012).clamp(0.0, 1.0);
        let decay = (-3.8 * t).exp();
        let envelope = attack * decay;
        let fundamental = (TAU * frequency * t).sin();
        let second = 0.32 * (TAU * frequency * 2.0 * t).sin();
        let third = 0.14 * (TAU * frequency * 3.01 * t).sin();

        self.sample += 1;
        Some((fundamental + second + third) * envelope * 0.16)
    }
}

impl Source for PianoTone {
    fn current_frame_len(&self) -> Option<usize> {
        Some((self.total_samples - self.sample) as usize)
    }

    fn channels(&self) -> u16 {
        1
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        Some(Duration::from_secs_f32(
            self.total_samples as f32 / self.sample_rate as f32,
        ))
    }
}

fn init_audio(world: &mut World) {
    if world.contains_resource::<AutoScreenshot>() {
        return;
    }

    match AudioOutput::new() {
        Ok(audio) => world.insert_non_send_resource(audio),
        Err(error) => warn!("Audio output unavailable: {error}"),
    }
}

#[derive(Component)]
struct MidiTabText;

#[derive(Clone, Copy)]
struct TimedMidiEvent {
    time: f32,
    note: u8,
    on: bool,
}

#[derive(Resource)]
struct MidiPlayback {
    file_name: Option<String>,
    status: String,
    events: Vec<TimedMidiEvent>,
    cursor: usize,
    active_notes: HashSet<u8>,
    elapsed: f32,
    duration: f32,
    note_count: usize,
    playing: bool,
}

impl Default for MidiPlayback {
    fn default() -> Self {
        match parse_midi_bytes(include_bytes!("../examples/c_major_scale.mid")) {
            Ok((events, duration, note_count)) => Self {
                file_name: Some("c_major_scale.mid".to_string()),
                status: "Bundled example loaded".to_string(),
                events,
                cursor: 0,
                active_notes: HashSet::new(),
                elapsed: 0.0,
                duration,
                note_count,
                playing: false,
            },
            Err(error) => Self {
                file_name: None,
                status: format!("Bundled example failed to load: {error}"),
                events: Vec::new(),
                cursor: 0,
                active_notes: HashSet::new(),
                elapsed: 0.0,
                duration: 0.0,
                note_count: 0,
                playing: false,
            },
        }
    }
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    let piano_materials = PianoMaterials {
        white: materials.add(StandardMaterial {
            base_color: Color::srgb(0.94, 0.91, 0.84),
            perceptual_roughness: 0.32,
            ..default()
        }),
        white_pressed: materials.add(StandardMaterial {
            base_color: Color::srgb(0.78, 0.86, 0.92),
            perceptual_roughness: 0.38,
            ..default()
        }),
        black: materials.add(StandardMaterial {
            base_color: Color::srgb(0.015, 0.016, 0.018),
            perceptual_roughness: 0.58,
            ..default()
        }),
        black_pressed: materials.add(StandardMaterial {
            base_color: Color::srgb(0.10, 0.16, 0.22),
            perceptual_roughness: 0.55,
            ..default()
        }),
    };

    let wood = materials.add(StandardMaterial {
        base_color: Color::srgb(0.31, 0.13, 0.075),
        perceptual_roughness: 0.48,
        metallic: 0.02,
        ..default()
    });
    let brass = materials.add(StandardMaterial {
        base_color: Color::srgb(0.95, 0.68, 0.28),
        metallic: 0.75,
        perceptual_roughness: 0.26,
        ..default()
    });
    let felt = materials.add(StandardMaterial {
        base_color: Color::srgb(0.42, 0.035, 0.045),
        perceptual_roughness: 0.78,
        ..default()
    });
    let floor = materials.add(StandardMaterial {
        base_color: Color::srgb(0.09, 0.10, 0.11),
        perceptual_roughness: 0.7,
        ..default()
    });

    let white_mesh = meshes.add(Cuboid::new(
        WHITE_KEY_WIDTH - WHITE_KEY_GAP,
        WHITE_KEY_HEIGHT,
        WHITE_KEY_DEPTH,
    ));
    let black_mesh = meshes.add(Cuboid::new(
        BLACK_KEY_WIDTH,
        BLACK_KEY_HEIGHT,
        BLACK_KEY_DEPTH,
    ));

    let keyboard_width = WHITE_KEY_COUNT as f32 * WHITE_KEY_WIDTH;
    let left_edge = -keyboard_width / 2.0;
    let mut white_index = 0_usize;

    for midi in FIRST_MIDI..=LAST_MIDI {
        if is_black_key(midi) {
            let x = left_edge + white_index as f32 * WHITE_KEY_WIDTH;
            let rest_y = WHITE_KEY_HEIGHT + BLACK_KEY_HEIGHT / 2.0 - 0.02;

            commands.spawn((
                Mesh3d(black_mesh.clone()),
                MeshMaterial3d(piano_materials.black.clone()),
                Transform::from_xyz(x, rest_y, BLACK_KEY_Z_OFFSET),
                PianoKey {
                    midi,
                    is_black: true,
                    rest_y,
                },
            ));
        } else {
            let x = left_edge + (white_index as f32 + 0.5) * WHITE_KEY_WIDTH;
            let rest_y = WHITE_KEY_HEIGHT / 2.0;

            commands.spawn((
                Mesh3d(white_mesh.clone()),
                MeshMaterial3d(piano_materials.white.clone()),
                Transform::from_xyz(x, rest_y, 0.0),
                PianoKey {
                    midi,
                    is_black: false,
                    rest_y,
                },
            ));

            if midi % 12 == 0 {
                spawn_octave_marker(
                    &mut commands,
                    &mut meshes,
                    brass.clone(),
                    x,
                    WHITE_KEY_HEIGHT + 0.012,
                );
            }

            white_index += 1;
        }
    }

    commands.insert_resource(piano_materials);
    spawn_casework(&mut commands, &mut meshes, wood, felt, keyboard_width);

    commands.spawn((
        Mesh3d(meshes.add(Plane3d::default().mesh().size(42.0, 14.0).subdivisions(1))),
        MeshMaterial3d(floor),
        Transform::from_xyz(0.0, -0.09, 0.2),
    ));

    commands.spawn((
        PointLight {
            intensity: 7_500_000.0,
            range: 55.0,
            shadows_enabled: true,
            ..default()
        },
        Transform::from_xyz(-7.5, 8.0, 6.5),
    ));
    commands.spawn((
        PointLight {
            intensity: 2_400_000.0,
            range: 35.0,
            shadows_enabled: true,
            ..default()
        },
        Transform::from_xyz(8.0, 5.2, -4.5),
    ));

    commands.spawn((
        Camera3d::default(),
        Camera {
            order: 0,
            ..default()
        },
        Tonemapping::AcesFitted,
        Transform::from_xyz(0.0, 5.6, 9.2).looking_at(CAMERA_TARGET, Vec3::Y),
        OrbitCamera {
            yaw: 0.0,
            pitch: -0.56,
            radius: 10.8,
        },
    ));

    spawn_midi_tab(&mut commands);
}

fn spawn_midi_tab(commands: &mut Commands) {
    commands.spawn((
        Camera2d,
        Camera {
            order: 1,
            ..default()
        },
    ));
    commands.spawn((
        Node {
            position_type: PositionType::Absolute,
            left: Val::Px(18.0),
            top: Val::Px(16.0),
            padding: UiRect::axes(Val::Px(14.0), Val::Px(10.0)),
            border: UiRect::all(Val::Px(1.0)),
            ..default()
        },
        BackgroundColor(Color::srgba(0.025, 0.029, 0.034, 0.86)),
        BorderColor(Color::srgba(0.88, 0.76, 0.50, 0.65)),
        children![(
            Text::new("MIDI  |  Drop a .mid or .midi file onto the window"),
            TextFont {
                font_size: 15.0,
                ..default()
            },
            TextColor(Color::srgb(0.92, 0.88, 0.78)),
            MidiTabText,
        )],
    ));
}

fn spawn_casework(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    wood: Handle<StandardMaterial>,
    felt: Handle<StandardMaterial>,
    keyboard_width: f32,
) {
    let case_width = keyboard_width + 0.9;

    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(case_width, 0.28, 5.55))),
        MeshMaterial3d(wood.clone()),
        Transform::from_xyz(0.0, -0.16, 0.0),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(case_width, 0.8, 0.44))),
        MeshMaterial3d(wood.clone()),
        Transform::from_xyz(0.0, 0.28, -2.92),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(case_width, 0.07, 0.22))),
        MeshMaterial3d(felt),
        Transform::from_xyz(0.0, 0.22, -2.52),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(0.34, 0.58, 5.75))),
        MeshMaterial3d(wood.clone()),
        Transform::from_xyz(-case_width / 2.0 + 0.17, 0.10, 0.0),
    ));
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(0.34, 0.58, 5.75))),
        MeshMaterial3d(wood),
        Transform::from_xyz(case_width / 2.0 - 0.17, 0.10, 0.0),
    ));
}

fn spawn_octave_marker(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    material: Handle<StandardMaterial>,
    x: f32,
    y: f32,
) {
    commands.spawn((
        Mesh3d(meshes.add(Cuboid::new(0.18, 0.018, 0.055))),
        MeshMaterial3d(material),
        Transform::from_xyz(x, y, 2.08),
    ));
}

fn control_camera(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    mut camera: Query<(&mut Transform, &mut OrbitCamera), With<Camera3d>>,
) {
    let Ok((mut transform, mut orbit)) = camera.single_mut() else {
        return;
    };

    let delta = time.delta_secs();
    let turn_speed = 1.35 * delta;
    let zoom_speed = 6.0 * delta;

    if keys.pressed(KeyCode::ArrowLeft) {
        orbit.yaw += turn_speed;
    }
    if keys.pressed(KeyCode::ArrowRight) {
        orbit.yaw -= turn_speed;
    }
    if keys.pressed(KeyCode::ArrowUp) {
        orbit.pitch = (orbit.pitch - turn_speed).clamp(-1.18, -0.16);
    }
    if keys.pressed(KeyCode::ArrowDown) {
        orbit.pitch = (orbit.pitch + turn_speed).clamp(-1.18, -0.16);
    }
    if keys.pressed(KeyCode::Equal) {
        orbit.radius = (orbit.radius - zoom_speed).clamp(5.8, MAX_CAMERA_RADIUS);
    }
    if keys.pressed(KeyCode::Minus) {
        orbit.radius = (orbit.radius + zoom_speed).clamp(5.8, MAX_CAMERA_RADIUS);
    }

    let yaw = Quat::from_rotation_y(orbit.yaw);
    let pitch = Quat::from_rotation_x(orbit.pitch);
    let offset = yaw * pitch * Vec3::new(0.0, 0.0, orbit.radius);
    transform.translation = CAMERA_TARGET + offset;
    transform.look_at(CAMERA_TARGET, Vec3::Y);
}

fn animate_pressed_keys(
    keys: Res<ButtonInput<KeyCode>>,
    playback: Res<MidiPlayback>,
    materials: Res<PianoMaterials>,
    audio: Option<NonSend<AudioOutput>>,
    mut query: Query<(
        &PianoKey,
        &mut Transform,
        &mut MeshMaterial3d<StandardMaterial>,
    )>,
) {
    for (key, mut transform, mut material) in &mut query {
        let computer_key_pressed = mapped_keyboard_notes()
            .iter()
            .any(|(code, midi)| *midi == key.midi && keys.pressed(*code));
        let computer_key_just_pressed = mapped_keyboard_notes()
            .iter()
            .any(|(code, midi)| *midi == key.midi && keys.just_pressed(*code));
        let pressed = computer_key_pressed || playback.active_notes.contains(&key.midi);

        if computer_key_just_pressed {
            if let Some(audio) = audio.as_deref() {
                audio.play_note(key.midi);
            }
        }

        let target_y = if pressed {
            key.rest_y - 0.075
        } else {
            key.rest_y
        };
        transform.translation.y = transform.translation.y.lerp(target_y, 0.35);

        let target_material = match (key.is_black, pressed) {
            (true, true) => materials.black_pressed.clone(),
            (true, false) => materials.black.clone(),
            (false, true) => materials.white_pressed.clone(),
            (false, false) => materials.white.clone(),
        };
        if material.0 != target_material {
            material.0 = target_material;
        }
    }
}

fn mapped_keyboard_notes() -> &'static [(KeyCode, u8)] {
    &[
        (KeyCode::KeyZ, 60),
        (KeyCode::KeyS, 61),
        (KeyCode::KeyX, 62),
        (KeyCode::KeyD, 63),
        (KeyCode::KeyC, 64),
        (KeyCode::KeyV, 65),
        (KeyCode::KeyG, 66),
        (KeyCode::KeyB, 67),
        (KeyCode::KeyH, 68),
        (KeyCode::KeyN, 69),
        (KeyCode::KeyJ, 70),
        (KeyCode::KeyM, 71),
        (KeyCode::KeyQ, 72),
        (KeyCode::Digit2, 73),
        (KeyCode::KeyW, 74),
        (KeyCode::Digit3, 75),
        (KeyCode::KeyE, 76),
        (KeyCode::KeyR, 77),
        (KeyCode::Digit5, 78),
        (KeyCode::KeyT, 79),
        (KeyCode::Digit6, 80),
        (KeyCode::KeyY, 81),
        (KeyCode::Digit7, 82),
        (KeyCode::KeyU, 83),
    ]
}

fn is_black_key(midi: u8) -> bool {
    matches!(midi % 12, 1 | 3 | 6 | 8 | 10)
}

fn handle_midi_drop(
    mut drop_events: EventReader<FileDragAndDrop>,
    mut playback: ResMut<MidiPlayback>,
) {
    for event in drop_events.read() {
        let FileDragAndDrop::DroppedFile { path_buf, .. } = event else {
            continue;
        };

        if !is_midi_path(path_buf) {
            playback.status = format!("Ignored non-MIDI file: {}", display_name(path_buf));
            continue;
        }

        match fs::read(path_buf)
            .map_err(|error| error.to_string())
            .and_then(|bytes| parse_midi_bytes(&bytes))
        {
            Ok((events, duration, note_count)) => {
                playback.file_name = Some(display_name(path_buf));
                playback.status = "Loaded".to_string();
                playback.events = events;
                playback.cursor = 0;
                playback.active_notes.clear();
                playback.elapsed = 0.0;
                playback.duration = duration;
                playback.note_count = note_count;
                playback.playing = true;
            }
            Err(error) => {
                playback.file_name = Some(display_name(path_buf));
                playback.status = format!("Could not load MIDI: {error}");
                playback.events.clear();
                playback.cursor = 0;
                playback.active_notes.clear();
                playback.elapsed = 0.0;
                playback.duration = 0.0;
                playback.note_count = 0;
                playback.playing = false;
            }
        }
    }
}

fn control_midi_playback(keys: Res<ButtonInput<KeyCode>>, mut playback: ResMut<MidiPlayback>) {
    if playback.events.is_empty() {
        return;
    }

    if keys.just_pressed(KeyCode::KeyP) {
        playback.playing = !playback.playing;
        playback.status = if playback.playing {
            "Playing".to_string()
        } else {
            "Paused".to_string()
        };
    }

    if keys.just_pressed(KeyCode::Backspace) {
        playback.cursor = 0;
        playback.elapsed = 0.0;
        playback.active_notes.clear();
        playback.playing = true;
        playback.status = "Restarted".to_string();
    }
}

fn update_midi_playback(
    time: Res<Time>,
    audio: Option<NonSend<AudioOutput>>,
    mut playback: ResMut<MidiPlayback>,
) {
    if !playback.playing || playback.events.is_empty() {
        return;
    }

    playback.elapsed += time.delta_secs();

    while playback
        .events
        .get(playback.cursor)
        .is_some_and(|event| event.time <= playback.elapsed)
    {
        let event = playback.events[playback.cursor];
        if event.on {
            playback.active_notes.insert(event.note);
            if let Some(audio) = audio.as_deref() {
                audio.play_note(event.note);
            }
        } else {
            playback.active_notes.remove(&event.note);
        }
        playback.cursor += 1;
    }

    if playback.cursor >= playback.events.len() && playback.elapsed >= playback.duration {
        playback.playing = false;
        playback.active_notes.clear();
        playback.status = "Finished".to_string();
    }
}

fn update_midi_tab(
    playback: Res<MidiPlayback>,
    mut text_query: Query<&mut Text, With<MidiTabText>>,
) {
    if !playback.is_changed() {
        return;
    }

    let Ok(mut text) = text_query.single_mut() else {
        return;
    };

    let file = playback.file_name.as_deref().unwrap_or("No file loaded");
    let playback_state = if playback.playing {
        "Playing"
    } else {
        "Stopped"
    };
    **text = format!(
        "MIDI  |  {file}  |  {}  |  {playback_state}  |  {:.1}/{:.1}s  |  {} notes",
        playback.status, playback.elapsed, playback.duration, playback.note_count
    );
}

#[derive(Clone, Copy)]
enum RawMidiKind {
    Tempo(u32),
    NoteOn(u8),
    NoteOff(u8),
}

#[derive(Clone, Copy)]
struct RawMidiEvent {
    tick: u64,
    kind: RawMidiKind,
}

fn parse_midi_bytes(bytes: &[u8]) -> Result<(Vec<TimedMidiEvent>, f32, usize), String> {
    let smf = Smf::parse(bytes).map_err(|error| error.to_string())?;
    let ticks_per_beat = match smf.header.timing {
        Timing::Metrical(ticks) => ticks.as_int() as f64,
        Timing::Timecode(_, _) => {
            return Err("SMPTE timecode MIDI files are not supported yet".to_string());
        }
    };

    let mut raw_events = Vec::new();
    for track in &smf.tracks {
        let mut tick = 0_u64;
        for event in track {
            tick = tick.saturating_add(event.delta.as_int() as u64);
            match event.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(tempo)) => {
                    raw_events.push(RawMidiEvent {
                        tick,
                        kind: RawMidiKind::Tempo(tempo.as_int()),
                    });
                }
                TrackEventKind::Midi { message, .. } => match message {
                    MidiMessage::NoteOn { key, vel } if vel.as_int() > 0 => {
                        raw_events.push(RawMidiEvent {
                            tick,
                            kind: RawMidiKind::NoteOn(key.as_int()),
                        });
                    }
                    MidiMessage::NoteOn { key, .. } | MidiMessage::NoteOff { key, .. } => {
                        raw_events.push(RawMidiEvent {
                            tick,
                            kind: RawMidiKind::NoteOff(key.as_int()),
                        });
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    raw_events.sort_by_key(|event| {
        let order = match event.kind {
            RawMidiKind::Tempo(_) => 0_u8,
            RawMidiKind::NoteOff(_) => 1,
            RawMidiKind::NoteOn(_) => 2,
        };
        (event.tick, order)
    });

    let mut tempo_us_per_beat = 500_000_u32;
    let mut current_tick = 0_u64;
    let mut current_time = 0.0_f64;
    let mut timed_events = Vec::new();
    let mut note_count = 0_usize;

    for raw in raw_events {
        let delta_ticks = raw.tick.saturating_sub(current_tick);
        current_time +=
            delta_ticks as f64 * tempo_us_per_beat as f64 / 1_000_000.0 / ticks_per_beat;
        current_tick = raw.tick;

        match raw.kind {
            RawMidiKind::Tempo(tempo) => tempo_us_per_beat = tempo,
            RawMidiKind::NoteOn(note) if (FIRST_MIDI..=LAST_MIDI).contains(&note) => {
                timed_events.push(TimedMidiEvent {
                    time: current_time as f32,
                    note,
                    on: true,
                });
                note_count += 1;
            }
            RawMidiKind::NoteOff(note) if (FIRST_MIDI..=LAST_MIDI).contains(&note) => {
                timed_events.push(TimedMidiEvent {
                    time: current_time as f32,
                    note,
                    on: false,
                });
            }
            _ => {}
        }
    }

    let duration = timed_events.last().map_or(0.0, |event| event.time);
    if timed_events.is_empty() {
        return Err("No playable notes found in the A0-C8 piano range".to_string());
    }

    Ok((timed_events, duration, note_count))
}

fn is_midi_path(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("mid") || extension.eq_ignore_ascii_case("midi")
        })
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("MIDI file")
        .to_string()
}

fn screenshot_arg() -> Option<PathBuf> {
    let mut args = env::args_os();
    while let Some(arg) = args.next() {
        if arg == "--screenshot" {
            return args.next().map(PathBuf::from);
        }
    }
    None
}

fn auto_screenshot(
    mut commands: Commands,
    request: Option<ResMut<AutoScreenshot>>,
    mut app_exit: EventWriter<AppExit>,
) {
    let Some(mut request) = request else {
        return;
    };

    if request.requested {
        if request.path.exists() {
            app_exit.write(AppExit::Success);
        }
        return;
    }

    if request.frames_until_capture > 0 {
        request.frames_until_capture -= 1;
        return;
    }

    commands
        .spawn(Screenshot::primary_window())
        .observe(save_to_disk(request.path.clone()));
    request.requested = true;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_example_midi_loads() {
        let bytes = include_bytes!("../examples/c_major_scale.mid");
        let (events, duration, note_count) =
            parse_midi_bytes(bytes).expect("example MIDI should parse");

        assert_eq!(note_count, 15);
        assert_eq!(events.first().map(|event| event.note), Some(60));
        assert_eq!(events.last().map(|event| event.note), Some(60));
        assert!(duration > 3.0);
    }
}
