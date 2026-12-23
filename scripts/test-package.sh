#!/usr/bin/env bash
# Install a package as a reader would, start it and look at it, and remove it
# again. For a machine to throw away, such as a container, and as root:
#
#   scripts/test-package.sh Wirespan-x86_64.rpm
#
# It takes the .rpm, .deb, .pkg.tar.zst and .tar.gz. The package goes in before
# the tools for the test do, so that it has to bring in all it needs.
set -euo pipefail
package=$1
. /etc/os-release
test ! -e /usr/bin/wirespan

case $package in
  *.rpm)
    # The repository left out is on a server that GitHub's runners can't reach.
    dnf install -y --disablerepo=fedora-cisco-openh264 "./$package"
    rpm -ql wirespan > installed.txt
    ;;
  *.deb)
    apt-get update
    apt-get install -y "./$package"
    dpkg -L wirespan > installed.txt
    ;;
  *.pkg.tar.zst)
    # What pacman checks before an install doesn't work in a container.
    sed -i -e 's/^CheckSpace/#&/' -e 's/^\[options\]/&\nDisableSandbox/' /etc/pacman.conf
    pacman -Syu --noconfirm
    pacman -U --noconfirm "./$package"
    pacman -Qkk wirespan
    pacman -Qlq wirespan > installed.txt
    ;;
  *.tar.gz)
    # What install.sh tells a reader to install first.
    case $ID in
      opensuse*)
        # Its server now and then takes too long to answer.
        for _ in 1 2 3 4 5; do zypper -n refresh && break; sleep 30; done
        zypper -n install libgtk-4-1 libwebkitgtk-6_0-4
        ;;
      debian | ubuntu)
        apt-get update
        apt-get install -y libgtk-4-1 libwebkitgtk-6.0-4
        ;;
      *) echo "no packages known for $ID" >&2; exit 1 ;;
    esac
    tar -xzf "$package"
    tar -tzf "$package" > archive.txt
    folder=$(sed -n '1s|/.*||p' archive.txt)
    "$folder/install.sh"
    grep -E "^$folder/(bin|share)/.*[^/]$" archive.txt | sed "s|^$folder|$HOME/.local|" > installed.txt
    test -s installed.txt
    ;;
  *) echo "what is $package?" >&2; exit 2 ;;
esac

case $ID in
  fedora)
    dnf install -y --disablerepo=fedora-cisco-openh264 ImageMagick \
      dbus-daemon python3 tesseract xdotool xorg-x11-server-Xvfb xorg-x11-xauth
    ;;
  debian | ubuntu)
    apt-get install -y --no-install-recommends dbus imagemagick \
      libglib2.0-bin python3 tesseract-ocr xauth xdotool xvfb
    ;;
  arch | archarm)
    pacman -S --noconfirm --needed dbus glib2 imagemagick python tesseract \
      tesseract-data-eng xdotool xorg-server-xvfb xorg-xauth
    ;;
  opensuse*)
    zypper -n --ignore-unknown install ImageMagick dbus-1-daemon dbus-1-tools \
      gawk glib2-tools python3 tesseract-ocr xauth xdotool xvfb-run
    ;;
esac
for tool in awk convert dbus-run-session gio gsettings import python3 tesseract \
  xauth xdotool xvfb-run; do
  command -v "$tool" > /dev/null || { echo "the test needs $tool" >&2; exit 1; }
done
scripts/smoke-test.sh native

case $package in
  *.rpm) dnf remove -y wirespan ;;
  *.deb) apt-get remove -y wirespan ;;
  *.pkg.tar.zst) pacman -R --noconfirm wirespan ;;
  *.tar.gz) "$folder/install.sh" --remove ;;
esac
while read -r file; do
  [ -d "$file" ] || [ ! -e "$file" ] || { echo "still there: $file"; exit 1; }
done < installed.txt
# The reader's own feeds stay.
test -s "$HOME/.local/share/wirespan/local.opml"
echo "$package is fine on $PRETTY_NAME"
