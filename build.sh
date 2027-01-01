#!/bin/sh
# Builds and tests on the build host and brings the results back.
#   ./build.sh check     tests and lints
#   ./build.sh phone     optimised arm64 programs into out/
#   ./build.sh source    source package for the Open Build Service into out/source
#   ./build.sh flatpak   signed Flatpak source into out/pages, after `phone`. The key is in ~/.config/fettle-flatpak there
#   ./build.sh host      programs for the build host, to try the app without a phone
set -eu
cd "$(dirname "$0")"
host=${FETTLE_BUILD_HOST:?Set it to the SSH name of the build machine}
dir=work/fettle/src
ssh "$host" mkdir -p "$dir"
rsync -a --delete --exclude out --exclude target ./ "$host:$dir/"
box() {
  ssh "$host" "docker run --rm --memory 6g --cpu-shares 256 --name fettle-$1-$$ -u \$(id -u):\$(id -g) -e HOME=/tmp -e CARGO_HOME=/work/cargo -e CARGO_BUILD_JOBS=4 -e CARGO_INCREMENTAL=0 \
    ${3:-} -v ~/work/fettle:/work -w /work/src fettle-build sh -c 'export CARGO_TARGET_DIR=/work/target; $2'"
}
trap 'rsync -aq "$host:$dir/Cargo.lock" . || true' EXIT
case ${1:-check} in
  check) box check 'cargo clippy -q --all-targets -- -D warnings && cargo test --lib --bins --tests -q' ;;
  phone) box phone 'cargo build -q --release --target aarch64-unknown-linux-gnu'
         mkdir -p out && rsync -a "$host:work/fettle/target/aarch64-unknown-linux-gnu/release/fettle" "$host:work/fettle/target/aarch64-unknown-linux-gnu/release/fettle-gtk" out/ && ls -l out ;;
  source) box source packaging/source.sh && mkdir -p out && rsync -a --delete "$host:work/fettle/target/source/" out/source/ && ls -l out/source ;;
  flatpak) box flatpak 'GNUPGHOME=/key packaging/flatpak/build.sh /work/target/aarch64-unknown-linux-gnu/release /work/target/pages' '-v ~/.config/fettle-flatpak:/key'
         mkdir -p out && rsync -a --delete --exclude .git "$host:work/fettle/target/pages/" out/pages/ && ls -l out/pages ;;
  host)  box host 'cargo build -q' ;;
esac
