# Fettle

Is your Linux phone in fine fettle? Fettle finds out what works on a phone that runs mainline Linux. Most tests use the part for real and measure it: Fettle plays a tone and listens for it with the microphone, lights the torch and looks for it with the camera, compares pictures from the video engine with the originals, and lets the graphics chip calculate against the processor.

    sudo fettle run gpu           # one group, 18 seconds on a Pixel 4a
    fettle run --quiet-only       # no sound, light, vibration or sleep
    fettle report > phone.md      # the latest results as Markdown

<img src="data/screenshots/home.png" width="270" alt="Start page of Fettle on a Pixel 4a: 65 of 97 tests work, 10 work partly, none is broken, 10 gave no result and 12 were not started">

A Pixel 4a answers, among others:

    works  gpu.draw             FD618 drew 5 screens without a wrong pixel
    works  gpu.steps            All 7 clocks work: 3.9× the clock gives 3.5× the speed

The app `fettle-gtk` shows the same tests for a touch screen. `fettle list` names all of them.

| Result | Meaning |
|-|-|
| works | The part did its job and the measured value is in range |
| partly | It answers, but slower, weaker or with errors in the kernel log |
| does not work | The phone has this part and it gave no usable result |
| no result | Nothing to judge: no SIM card, no cable, a missing tool |

Most tests need a measured result to say "works". A few only check that Linux has a driver or offers the function: the watchdog, the secure world, encryption hardware and the list of video engines.

On the console the last two appear as `FAILED` and `skip`. In the report, "no result" is "Not tested", and a test you have not started is "Not run".

## Install

Packages for arm64 come from the [Open Build Service](https://build.opensuse.org/project/show/home:realni:fettle). The repository holds only Fettle.

**Debian 13 and Mobian.** On Debian testing or unstable, write `Debian_Testing` or `Debian_Unstable` in the first line:

    repo=https://download.opensuse.org/repositories/home:/realni:/fettle/Debian_13
    sudo curl -fsSL "$repo/Release.key" -o /etc/apt/keyrings/fettle.asc
    echo "deb [signed-by=/etc/apt/keyrings/fettle.asc] $repo/ ./" | sudo tee /etc/apt/sources.list.d/fettle.list
    sudo apt update && sudo apt install fettle

**Fedora 44.** For Fedora 45, write `Fedora_45`:

    sudo dnf config-manager addrepo --from-repofile=https://download.opensuse.org/repositories/home:/realni:/fettle/Fedora_44/home:realni:fettle.repo
    sudo dnf install fettle

**openSUSE Tumbleweed:**

    sudo zypper addrepo https://download.opensuse.org/repositories/home:/realni:/fettle/openSUSE_Tumbleweed/home:realni:fettle.repo
    sudo zypper install fettle

**BengalOS.** Its system folder is read-only, so the packages above do not install there. Fettle comes as a Flatpak instead, and shows up in Bazaar. Open a terminal and add its source, once. The first line is for the runtime, which comes from Flathub:

    flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
    flatpak remote-add --user --if-not-exists fettle https://miromraz.github.io/fettle/fettle.flatpakrepo

Close Bazaar if it is open, start it again and search for Fettle. In the terminal, `flatpak install --user fettle io.github.miromraz.Fettle` does the same. The runtime is a download of about 410 MB, if no other app has brought it. Fettle itself is not on Flathub.

The window of the Flatpak runs in the sandbox. The tests do not: they need the real devices, so they run as a normal program of the phone. The phone asks for your password at the first test that needs it, once more at the next one, and then remembers it for a few minutes. For this, Fettle puts a copy of that program and a password rule into `/run`; both are gone after a restart. In a terminal, write `flatpak run --command=fettle io.github.miromraz.Fettle` instead of `fettle`, without `sudo`.

On 1 January 2027, on a Pixel 4a with BengalOS 0.26.1210.2, 63 tests that need no password got the same verdict from version 0.2.0 as from 0.1.1, except the compass: 90 µT counted as "works", 112 µT as "partly". The tests with the password ran only with 0.1.1. Other phones with Flatpak are untested.

Then open Fettle from the app list. There is no package for postmarketOS yet.

## Phones

| Phone | Kernel | Date | Works | Partly | Does not | No result |
|-|-|-|-|-|-|-|
| Google Pixel 4a (sunfish) | 7.4.0-sm7150-sunfish-loom17 | 1 January 2027 | 65 | 10 | 0 | 10 |
| Google Pixel 4a (sunfish) | 7.4.0-sm7150-sunfish-review17 | 29 December 2026 | 70 | 9 | 6 | 2 |
| Samsung Galaxy A52 4G (a52q) | 7.4.0-sm7125-a52q-review24s | 23 December 2026 | 67 | 10 | 3 | 8 |
| Planet Computers Gemini PDA | 7.4.0-mt6797-g26 | 23 December 2026 | 47 | 10 | 4 | 5 |

Tests that were not started are not counted, for example 12 on loom17 that need a person.

What does not work there:

- **Pixel 4a:** mobile network, data and text messages are untested, because no SIM card was inserted. In the run of 29 December ModemManager saw no modem, which caused five of the six failures. On kernel loom17 the modem answers. The sixth failure was satellite reception, where Fettle had not asked for administrator rights. With that fixed, it found a position with four satellites once on 1 January 2027, and only heard one satellite in the full run of that day.

  The run on loom17 was made without a cable and with sleep switched off in the system. Charging, the USB-C port, the USB link to a computer and three sleep tests therefore gave no result. On review17 the phone charged with 5.1 W and woke up from single and repeated sleep. The vibration test failed in the run on loom17, because the phone was being moved. Repeated with the phone lying still it passed, and the table counts that result.

  Partly working on loom17: the rotator, the power profiles, the compute and neural processors and the fingerprint reader as below, satellite reception, and the encryption engine. The focus test saw no change in sharpness, perhaps because the view had no detail. The sensor service sent no orientation, which is normal for a phone lying flat.

  Partly working on review17: the rotator turns pictures but does not shrink them, no driver acts on the power profiles, and the compass read 293 µT, where the Earth has 25 to 65. In deep sleep the memory rested, but the main supply stayed on. The kernel log held 41 errors. The fingerprint reader is there, but no finger was read. The compute and neural processors answer, but Fettle runs nothing on them. The encryption engine is not described for Linux.
- **Galaxy A52:** photo compression, the rotator and scaler, and the neural processor have no driver. Satellite reception heard five satellites but found no position in 40 seconds. The clock chip does not know the date and counts from 1970. The compass read 136 µT. No SIM card was inserted.
- **Gemini PDA:** the modem found no network and offers no storage for messages, the battery did not charge from a computer, and this kernel has no driver for the measuring inputs of the power chip (kernel g28 has one). Satellite reception has a driver, but no service that works out a position. The photo engine did not open a 12-megapixel photo. Apps get no rotation. Sound, vibration, brightness, switching the screen off and sleep were left out.

The review17 row of the Pixel includes the touch screen and the keys, which need a person. Not tested on any of the three: the headphone socket, NFC cards, fingerprints, a call, the proximity sensor, unplugging the cable, USB accessories, power use without a cable, and the checks by eye and ear. The keyboard and lid of the Gemini are also untested.

On other phones the app still runs. It then cannot tell a missing driver from a part that was never fitted, and says so.

## Chips

The app knows what each chip can do and at which clocks it is rated, so it also reports a function that Linux does not use at all. Both lists are in [src/device.rs](src/device.rs).

| Chip | Phone | Functions listed | Only checked for a driver |
|-|-|-|-|
| Snapdragon 720G (SM7125) | Galaxy A52 | 38 | DMA engine |
| Snapdragon 730G (SM7150) | Pixel 4a | 39 | DMA engine, face detection |
| Helio X20 series (MT6797) | Gemini PDA | 34 | picture interpolation, camera finishing, Bluetooth voice, sensor processor, command engine |

Most other functions have a test that uses them. The compute and neural processors are only checked for access, and the watchdog, secure world and encryption engine only for a driver. The two Snapdragons differ in clocks and face detection; the A52 and the Pixel also have different cameras, sound and charging parts, which come from the list of the phone. The Helio has no Vulkan driver and no compute or neural processor, records only H.264, and offers no idle state below a plain pause.

Some things no app can check: whether calls sound right to the other side, the camera's picture quality, water damage, and firmware that the maker locks, such as payment.

## Before you run everything

- The full run plays short tones, vibrates, lights the torch, turns the screen off and puts the phone to sleep seven times for about 20 seconds each. On the Pixel 4a it takes four to seven minutes. Deep sleep and power use need the cable unplugged.
- Ten or eleven tests, depending on the phone, always need administrator rights, among them sleep, clock steps, NFC and crash records. Others need them only where your user may not open the device. The app asks for the password; on a console, run `fettle` as root (not with the Flatpak).
- A broken driver can freeze the phone. After the restart, the app names the test that was running.
- Tests put brightness, volume and clock limits back, also when you stop them.

Results stay on the phone in `~/.local/share/fettle`, those of the Flatpak in `~/.var/app/io.github.miromraz.Fettle/data/fettle`. They are kept per kernel, so a test that worked on an earlier kernel is marked when it fails on a new one. Reports leave out network names, phone numbers, serial numbers and positions.

## Build

`./build.sh` builds in a container on another machine, which needs Docker and rsync. Prepare it once:

    export FETTLE_BUILD_HOST=name        # its SSH name
    ssh "$FETTLE_BUILD_HOST" docker build -t fettle-build - < tools/Dockerfile

`./build.sh phone` then puts arm64 programs into `out/`. Copy the whole source folder to the phone and run `sudo ./install.sh` there. `sudo ./install.sh --remove` takes Fettle off again.

After `./build.sh phone`, `./build.sh flatpak` packs the programs into a signed Flatpak source in `out/pages/`. It needs a GnuPG folder with a signing key without a password in `~/.config/fettle-flatpak` on the build machine. To publish your own copy, change `url` in `packaging/flatpak/build.sh`.

The programs need GTK 4.16 and libadwaita 1.6 or newer, and Rust 1.85 to build. Some tests use the GStreamer library with its base and good plugins, `cam` (libcamera-tools), `pactl`, `pw-cat`, `iw`, `mmcli`, `nmcli`, `bluetoothctl` or `fprintd-verify`. If one is missing, the test says which.

`./build.sh check` runs the lints and unit tests.

## Licence and origin

GPL-3.0-or-later. The code was written with an AI assistant and tested on the three phones above.
