# Sound

DerpOS drives Intel High Definition Audio controllers (`kernel/src/hda/`). It plays and records 16-bit stereo at
48 kHz.

## Commands

| Command | What it does |
|---|---|
| `sound` | the controller, every codec (vendor name, widgets) and its output and input paths |
| `beep [hz] [ms]` | a tone |
| `play <file.wav>` | a PCM WAV file (8 or 16 bit, mono or stereo, any rate) |
| `volume` | shows the master volume, the class volumes and the open channels |
| `volume <0-100>`, `volume mute`, `volume unmute` | sets the master volume, or mutes and unmutes it |
| `volume <system\|dos\|programs> <0-100>` | sets the volume of one class of sounds |
| `record <file.wav> [seconds 1-60]` | records the microphone (or line in, if there is none) into a WAV file, 5 s by default |

`record` and `volume` need the Audio right of the account. `record` also needs the Files right.

## Settings: Sound

The desktop's Settings app has a **Sound** page. It lists what the driver found (the controller, every codec and its
output paths), the audio devices on the PCI bus (so a sound chip the driver does not use is visible too), the master
volume with *Mute*, the volumes of system sounds, DOS programs and programs, and a *Test tone* button. A change applies
at once, like the `volume` command.

## Mixer

Every sound is a channel of the kernel mixer: the DOS machine (speaker, AdLib, Sound Blaster), beeps, WAV files and
programs. Each channel keeps its own rate, which is converted to 48 kHz. Volumes are applied per channel, per class
and to the sum, which is saturated to 16 bits, so loud mixes do not crackle. One mixer thread owns the device's output
ring. It sleeps until the controller has played a buffer (MSI completion interrupt) and stops the device when nothing
plays.

## Codecs

Each codec's widget graph is read generically. The driver searches paths from the DACs to every connected output pin
(line out, speaker, headphone) and from an ADC to an input pin (microphone first, then line in), and switches them on.
Amplifiers are set to 0 dB, never above. Everything the codec answers is treated as untrusted: counts are bounded,
connection lists are cut and every node must belong to the same function group. Known vendors (Realtek, Conexant,
IDT, SigmaTel, Analog Devices, VIA, C-Media, Creative and the HDMI codecs of Intel, AMD and NVIDIA) are named.
Fixes for single boards can be added in `quirks.rs`, from datasheets and our own measurements only.

While sound plays, the headphone jacks are checked about twice a second. With headphones plugged in, the built-in
speakers are switched off.

## Recording and privacy

There is only one recording at a time. While it runs, the shell says so when it starts and when it ends, and the
taskbar shows a red **REC** in place of the keyboard layout:

![The taskbar shows REC while `record` runs](screenshots/record.png)

The device's position register is taken modulo the capture ring, so a wrong value can at worst repeat or skip a part of
the ring, never read outside it.

## Testing in QEMU

`derptool drive --sound out.wav` attaches `hda-output` and writes what DerpOS plays into `out.wav`.
`--sound none` attaches `hda-duplex` with silence both ways, so `record` can be tried (QEMU's wav backend cannot
record). The regress group `sound` measures pitch and length of what is played and records one second.

## Not done yet

Real hardware tests across many codecs, unsolicited responses (jack events through the RIRB) and more than 2 channels
(surround). HDMI audio and other sound chips are listed under #12 and #66.
