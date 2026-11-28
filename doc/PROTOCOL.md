# Universal Control communication protocol

## Software stack

## Header

The packets were recorded as a part of a startup transaction
between Universal Control and Revelator io24. See [`types.rs`](./header.rs);
file for raw byte capture examples.

So far the structure of every one of them seems to be:

```
 All numbers are Little-Endian

 |-----------|
 | U         | - 4 byte header
 | C         |
 | \00       |
 | \01       |
 |-----------|
 | size      | - 2 byte size field
 |           |
 |-----------|
 | X         | - 2 byte packet type identifier (see below)
 | Y         |
 |-----------|
 | packet    |
 | data      |
 | ...       |
```

The size field includes following data, so the packet identifier and packet data.

## Packet types

Those packets are identified by two bytes in the packet header. So far
those bytes were always uppercase letters.

To see how they're parsed in code, look at [`types.rs`](../src/types.rs);

> **Note**
>
> A lot of the packets seem to have two 16-bit fields next to each other.
> Those are filled with values corresponding to lowercase letters
> (perhaps UTF-16 by accident?), such as g,h,j,k etc.
>
> I'm reffering to those occurences calling them "Address Pair",
> for the lack of a better name/understanding.
>
> Notably, a response to the PV message swaps those two values around
> (and doesn't change anything else).

### JM

Most probably means "JSON message". This packet stores an AddressPair,
a 32-bit size field and a JSON block in text format.

```
 All numbers are Little-Endian

 |-----------|
 | a         | - 2 byte AddressPair
 | b         |
 |-----------|
 | size      | - 32-bit size of the json payload (LE)
 |           |
 |           |
 |           |
 |-----------|
 | JSON      |

 | ...       |

 |           |
 |-----------|
```

The contents of those messages is rather obvious, and I'll document them in a separate document.

### PV

Most probably means "parameter value". As name implies, it's used to set
(and receive) values of different numeric parameters of the device, such
as mute state, send and fader positions etc.

The packet contains an AddressPair, a string identifier of the field, 3 bytes of padding
(seemingly always 00s) and a 32-bit float (LE).

> **Note**
>
> For boolean values, `0.0` (byte sequence `[0, 0, 0, 0]`) corresponds to `false`,
> and `1.0` (byte sequence `[0, 0, 0x80,0x3f]`) corresponds to `true`.

```
 |-----------|
 | a         | - 2 byte AddressPair
 | b         |
 |-----------|
 | name      | - string name of the parameter

 | ...       |

 |           |
 |-----------|
 | \00       | - 3 bytes of padding
 | \00       |
 | \00       |
 |-----------|
 | value     | - parameter value
 |           |
 |           |
 |           |
 |-----------|
```

### KA

"Keep-Alive". Contains an AddressPair, but the first field
is always 00. That could mean that the first field is the receiver field,
and it's 0 here because it's only meant to upkeep the subscription?
TBD.

### FR

Packet for asking for presets etc.
TBD.

### UM

No idea what UM stands for, but this packet is used together with the subscription packet
to indicate a random open UDP port that the device is supposed to send updates to.

The last 2 bytes of data are the port number.

The address pair in the UM packet seems to suggest that it's an identification packet.
The first field of the ap (a / dst) is always 0, while the second field (b / src) is a
value that later gets used in comms. Maybe the devices can route traffic between each other?

**Update (2026-11, UC talking to a Revelator io24):** the second field is the
*endpoint* being addressed, and the first is the client's own id. Replies swap
them. The PreSonus Hardware Access Service (which owns port 49670) exposes
several endpoints on one TCP connection, numbered consecutively per service run:

| endpoint | answers `Subscribe` with |
|----------|--------------------------|
| 0x66     | ZM `UpdateMidiEndpoints` |
| 0x67     | ZM `Synchronize` (the full device parameter tree), then `SubscriptionReply` |
| 0x68     | ZM `UpdateDevices` (device list: name, serial, firmware, sample rates) |

Endpoints that do not exist never answer. In the older captures in
`header.rs` the device was 0x66, so the address is not fixed; UC subscribes to
the lobby endpoints on startup and to the device only when its control panel
is opened (`Subscribe` with `"clientInternalName": "ucapp"`, then FR
`Listpresets/channel`). PVs to the device are echoed (to every subscriber)
only when they change the value.

### ZM

Most likely "zip message". Contains data compressed with `zlib`. In my testing
the magic header indicated `7801` (and `785E`), meaning "No Compression/low" - [source](https://stackoverflow.com/questions/9050260/what-does-a-zlib-header-look-like.)

Bytes 0..3 are unknown but likely decompressed size as u32 (+1 for `\0`?)
Bytes 4&5 are zlib magic number. From byte 6 onwards the payload starts.


### PS

Probably for selecting presets.
TBD.

### PL

Looks like it's used for preset lists for specific fat channel block presets.
(i.e. not full device presets, but e.g. EQ presets)

WRONG, it's for the device presets actually?
TBD.

### MS (meters, UDP)

Sent over UDP to the port from the UM packet, to 127.0.0.1, about 40 times a
second per block for as long as the device subscription lives. No extra
request is needed. Same `UC\0\1` + size header as TCP packets:

```
"MS" | from u16 (device endpoint) | to u16 (client id) | block name [4]
| 0u16 | count u16 | count × u16 value
| sections u8 | sections × (kind u8, sub u8, start u16, count u16)
```

`levl` carries signal levels as linear amplitude (65535 = 0 dBFS). On the
io24 (fw 1.28) its sections are:

| kind | count | values |
|------|-------|--------|
| 0    | 4     | mic 1, mic 2 pre-fader; then the same post-fader |
| 1    | 6     | Playback, Virtual A, Virtual B (L/R each) |
| 4    | 4     | Stream Mix A, Stream Mix B (L/R each) |
| 7    | 2     | Main L/R |

`redu` carries gain reduction (65535 = none) in 6 sections of kind 0 with
sub 1, 2, 4 and 0 (gate/comp/limiter per channel, guessed), kind 4 and kind 7.
The mic-to-index mapping was inferred from levels with mics idle and music
playing; see `src/meters.rs`.
