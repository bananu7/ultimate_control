# Ultimate Control panel

A one-window Tauri app for the things that take too many clicks in Universal
Control on a Revelator io24:

- mic 1 / mic 2 mute and 48V phantom power
- main mute
- speaker (`global/mainOutVolume`) and headphone (`global/phonesVolume`) volume, plus headphone mute

Keys: <kbd>1</kbd> / <kbd>2</kbd> toggle the mics, <kbd>M</kbd> main mute.
Scroll over a slider to nudge it 1% (Shift: 5%). Changes made elsewhere (the
volume knob, Universal Control) show up live.

The panel talks to the PreSonus Hardware Access Service on
`127.0.0.1:49670`, so run it on the Windows machine the interface is plugged
into. `UC_ADDR=host:port` points it somewhere else. It reconnects on its own if
the service restarts.

## Build

Needs Rust 1.85+ with the MSVC toolchain and WebView2 (both standard on
Windows 11). No Node or Tauri CLI needed; the frontend is plain files in
`dist/`.

From PowerShell:

```powershell
cd ui
cargo run --release
```

From WSL, using the Windows toolchain (keep the target dir on the Windows side):

```sh
cargo.exe build --release --manifest-path "$(wslpath -w ui/Cargo.toml)" \
  --target-dir 'C:\Users\<you>\AppData\Local\Temp\uc-ui-target'
```

The binary is `target/release/ultimate_control_ui.exe`. For an installer,
`cargo install tauri-cli --version "^2"` and then `cargo tauri build`.
