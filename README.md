# Checkup

Checkup finds out what works on a phone that runs mainline Linux. It uses each part for real and measures it: it plays a tone and listens for it with the microphone, lights the torch and looks for it with the camera, compares pictures from the video engine with the originals, and lets the graphics chip calculate against the processor.

    checkup run gpu                 # one group, about 35 seconds
    checkup run --quiet-only        # no sound, light, vibration or sleep
    checkup report > phone.md       # the latest results as Markdown

The app `checkup-gtk` shows the same tests for a touch screen. `checkup list` names all of them.

| Result | Meaning |
|-|-|
| works | The part did its job and the measured value is in range |
| partly | It answers, but slower, weaker or with errors in the kernel log |
| does not work | The phone has this part and it gave no usable result |
| no result | Nothing to judge: no SIM card, no cable, a missing tool |

A driver that loads does not count as "works".

## Phones

Results of 23 and 24 December 2026, from every test that needs no person:

| Phone | Kernel | Works | Partly | Does not | No result |
|-|-|-|-|-|-|
| Google Pixel 4a (sunfish) | 7.4.0-sm7150-sunfish-review8 | 62 | 10 | 2 | 10 |
| Samsung Galaxy A52 4G (a52q) | 7.4.0-sm7125-a52q-review24s | 67 | 10 | 3 | 8 |
| Planet Computers Gemini PDA | 7.4.0-mt6797-g26 | 47 | 10 | 4 | 5 |

What does not work there:

- **Pixel 4a:** the desktop's sensor service was not running, so apps got no rotation or light level, although the sensors themselves answer. The second failure was a mistake in the charging test: the charger holds a full battery on purpose. That test, the three screen tests and the vibration measurement are fixed and still have to be repeated there. The satellite receiver hears satellites but found no position indoors, the neural processor answers but no model was run on it, and the encryption engine is not described for Linux. The rotator turns pictures but does not shrink them. Deep sleep needs a run without the cable.
- **Galaxy A52:** photo compression, the rotator and scaler, and the neural processor have no driver.
- **Gemini PDA:** the modem found no network and offers no storage for messages, the battery did not charge from a computer, and this kernel has no driver for the measuring inputs of the power chip (kernel g28 has one). Sound, vibration and sleep were left out.

Keys, touch, the headphone socket, NFC cards, fingerprints and power use without a cable need a person. They have not been run on any of the three yet.

On other phones the app still runs. It then cannot tell a missing driver from a part that was never fitted, and says so.

## Chips

The app knows what each chip can do and at which clocks it is rated, so it also reports a function that Linux does not use at all. Both lists are in [src/device.rs](src/device.rs).

| Chip | Phone | Functions listed | Only checked for a driver |
|-|-|-|-|
| Snapdragon 720G (SM7125) | Galaxy A52 | 38 | DMA engine |
| Snapdragon 730G (SM7150) | Pixel 4a | 39 | DMA engine, face detection |
| Helio X20 series (MT6797) | Gemini PDA | 34 | picture interpolation, camera finishing, Bluetooth voice, sensor processor, command engine |

Every other function has a test that uses it. The two Snapdragons differ in clocks and face detection; the A52 and the Pixel also have different cameras, sound and charging parts, which come from the list of the phone. The Helio has no Vulkan driver and no compute or neural processor, records only H.264, and offers no idle state below a plain pause.

Some things no app can check: whether calls sound right to the other side, the camera's picture quality, water damage, and firmware that the maker locks, such as payment.

## Before you run everything

- The full run plays short tones, vibrates, lights the torch, turns the screen off and puts the phone to sleep.
- Twelve tests always need administrator rights, among them sleep, clock steps, NFC and crash records. Others need them only where your user may not open the device. The app asks for the password; on a console, run `checkup` as root.
- A broken driver can freeze the phone. After the restart, the app names the test that was running.
- Tests put brightness, volume and clock limits back, also when you stop them.

Results stay on the phone in `~/.local/share/checkup`. They are kept per kernel, so a test that worked on an earlier kernel is marked when it fails on a new one. Reports leave out network names, phone numbers, serial numbers and positions.

## Build

`./build.sh phone` builds arm64 programs into `out/` in a container on another machine (`CHECKUP_BUILD_HOST`, needs Docker and the image from [tools/Dockerfile](tools/Dockerfile) with the name `checkup-build`). Copy the folder to the phone and run `sudo ./install.sh`. `sudo ./install.sh --remove` takes it off again.

The programs need glibc 2.39, GTK 4.16 and libadwaita 1.6 or newer. Some tests use the GStreamer library with its base and good plugins, `cam` (libcamera-tools), `pactl`, `pw-cat`, `iw`, `mmcli`, `nmcli`, `bluetoothctl` or `fprintd-verify`. If one is missing, the test says which.

`./build.sh check` runs the lints and unit tests.

## Licence and origin

GPL-3.0-or-later. The code was written with an AI assistant.
