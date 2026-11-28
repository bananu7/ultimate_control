# ultimate_control
REaRiiR (Reverse Engineering and Rewriting it in Rust) of Presonus Universal Control software

Looking for a way to control StudioLive mixers via UCNET? See if [this repo](https://github.com/featherbear/presonus-studiolive-api) can help.

## Building

Requires Rust 1.85 or newer (edition 2024). Install via [rustup](https://rustup.rs), then:

```sh
cargo build
cargo test
```

## Usage

The PreSonus Hardware Access Service (installed with Universal Control)
must be running: it hosts the UCNET server on port 49670 that the device is
reached through. The Universal Control window itself is just another client
and can stay open.

```sh
cargo run --bin app -- monitor              # print all traffic, reconnects on drop
cargo run --bin app -- dump-state           # every parameter path and value
cargo run --bin app -- get main/ch1/mute
cargo run --bin app -- main-mute on         # mute the main bus (main-mute off to unmute)
cargo run --bin app -- hardware-mute on     # physical button state; the io24 reverts it at once
cargo run --bin app -- set line/ch1/volume 0.735
```

From WSL2 (default NAT networking) `127.0.0.1` is the Linux VM, not Windows;
point `--addr` at the Windows host instead:

```sh
cargo run --bin app -- --addr "$(ip route show default | awk '{print $3}'):49670" dump-state
```

The server gives the device an endpoint address that changes between
service runs (it was `0x67` on an io24 in 2026-11, `0x66` in older captures),
so the app finds it by subscribing to every candidate; `-v` prints which one
answered, and `--endpoint 67` skips the search.

`set` and the mute commands wait for the device to echo the new value back,
so a confirmation line means the device accepted it. The device only echoes
changes, so setting a value it already has is confirmed from the state it
sent on connect. Known parameter paths
are in [`src/params.rs`](src/params.rs); `dump-state` lists everything your
device actually exposes.

Protocol notes live in [`doc/`](doc/).
