# 3D Piano Keyboard

A procedural 3D piano keyboard written in Rust with Bevy. It renders the full standard 88-key range from A0 to C8, with wood casework, black and white key geometry, octave markers, lights, and an orbiting camera.

## Screenshot

![3D piano keyboard with MIDI tab](assets/piano-keyboard.png)

The app also has a small MIDI tab overlay. It loads the bundled example MIDI on startup, and you can drop any `.mid` or `.midi` file onto the window to replace it. Playable notes in the A0-C8 range will animate on the keyboard.

Sound is synthesized in-app, so MIDI playback and mapped computer-key notes are audible without an external soundfont.

An example MIDI file is included at `examples/c_major_scale.mid`.

## Run

```sh
cargo run
```

To regenerate the README screenshot:

```sh
cargo run -- --screenshot assets/piano-keyboard.png
```

## Controls

- Arrow keys: orbit and tilt the camera
- `=` / `-`: zoom in and out
- Drop `.mid` / `.midi` onto the window: load and play MIDI
- `P`: play, pause, or resume loaded MIDI playback
- `Backspace`: restart loaded MIDI playback
- `Z S X D C V G B H N J M`: play/press C4 through B4 visually
- `Q 2 W 3 E R 5 T 6 Y 7 U`: play/press C5 through B5 visually
