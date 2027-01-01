#!/bin/sh
# Makes the signed Flatpak source from the arm64 programs. Runs inside the build container.
#   build.sh PROGRAMS OUTDIR        GNUPGHOME holds the signing key
set -eu
cd "$(dirname "$0")/../.."
programs=$1 out=$2
id=io.github.miromraz.Fettle
url=https://miromraz.github.io/fettle
key=$(gpg --batch --list-secret-keys --with-colons | sed -n 's/^fpr:*\([^:]*\):$/\1/p' | head -1)
b=$(mktemp -d)
cat > "$b/metadata" <<M
[Application]
name=$id
runtime=org.freedesktop.Platform/aarch64/26.08
sdk=org.freedesktop.Sdk/aarch64/26.08
M
f=$b/files
install -D -m755 -t "$f/bin" "$programs/fettle" "$programs/fettle-gtk" packaging/flatpak/fettle-start
install -D -m644 -t "$f/share/licenses/$id" LICENSE packaging/debian/copyright
install -D -m644 -t "$f/share/metainfo" data/$id.metainfo.xml
install -D -m644 -t "$f/share/icons/hicolor/scalable/apps" data/$id.svg
install -D -m644 -t "$f/share/applications" data/$id.desktop
sed -i 's/^Exec=.*/Exec=fettle-start/' "$f/share/applications/$id.desktop"
appstreamcli compose --prefix=/ --origin=$id --components=$id --result-root="$f" --data-dir="$f/share/app-info/xmls" --icons-dir="$f/share/app-info/icons/flatpak" "$f"
flatpak build-finish --command=fettle-start --talk-name=org.freedesktop.Flatpak "$b"
rm -rf "$out" && mkdir -p "$out"
flatpak build-export --disable-sandbox --arch=aarch64 --gpg-sign="$key" "$out/repo" "$b" stable
flatpak build-update-repo --title=Fettle --default-branch=stable --gpg-sign="$key" "$out/repo"
rm -rf "$b"
pub=$(gpg --batch --export "$key" | base64 -w0)
cat > "$out/fettle.flatpakrepo" <<R
[Flatpak Repo]
Title=Fettle
Comment=Tests every part of a phone running mainline Linux
Homepage=https://github.com/miromraz/fettle
Url=$url/repo/
DefaultBranch=stable
GPGKey=$pub
R
printf '<!doctype html><meta http-equiv="refresh" content="0;url=https://github.com/miromraz/fettle#install"><title>Fettle</title>\n' > "$out/index.html"
touch "$out/.nojekyll"
