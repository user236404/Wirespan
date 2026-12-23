#!/usr/bin/env bash
# Start the installed Wirespan from its menu entry, the way a click on the icon
# does, on a virtual screen with one feed to read, and
# check that its window appears, that the feed arrives and that an article is
# dark in dark mode. The pictures and the log land in smoke-test/.
#
#   scripts/smoke-test.sh flatpak
#   scripts/smoke-test.sh native     any other package
set -euo pipefail

APP_ID=io.github.user236404.Wirespan
OUT="$PWD/smoke-test"
case "${1:-}" in
  flatpak)
    export XDG_DATA_DIRS="$HOME/.local/share/flatpak/exports/share:/usr/local/share:/usr/share"
    ENTRY="$HOME/.local/share/flatpak/exports/share/applications/$APP_ID.desktop"
    GSETTINGS="flatpak run --user --command=gsettings $APP_ID"
    DATA="$HOME/.var/app/$APP_ID/data/wirespan"
    ;;
  native)
    # The .tar.gz is in ~/.local, the packages are in /usr.
    ENTRY="$HOME/.local/share/applications/$APP_ID.desktop"
    [ -e "$ENTRY" ] || ENTRY="/usr/share/applications/$APP_ID.desktop"
    GSETTINGS=gsettings
    DATA="$HOME/.local/share/wirespan"
    # A container has no dconf service to keep settings.
    export GSETTINGS_BACKEND=keyfile
    ;;
  *) echo "say flatpak or native" >&2; exit 2 ;;
esac
mkdir -p "$OUT/www" "$DATA"

cat > "$OUT/www/feed.xml" <<XML
<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0"><channel><title>Smoke Test</title><link>http://127.0.0.1:8099/</link>
<item><title>A bird on a wire</title><link>http://127.0.0.1:8099/1</link><guid>bird-1</guid>
<pubDate>$(date -R)</pubDate><description>&lt;p&gt;It sat there and read the news.&lt;/p&gt;</description></item>
</channel></rss>
XML
cat > "$DATA/local.opml" <<XML
<?xml version="1.0" encoding="UTF-8"?>
<opml version="1.1"><head><title>Subscriptions</title></head><body>
<outline text="Smoke Test" title="Smoke Test" type="rss" version="RSS" htmlUrl="http://127.0.0.1:8099/" xmlUrl="http://127.0.0.1:8099/feed.xml"/>
</body></opml>
XML
python3 -m http.server 8099 --bind 127.0.0.1 --directory "$OUT/www" > "$OUT/requests.log" 2>&1 &
SERVER=$!
trap 'kill $SERVER 2>/dev/null || true; [ "$1" = native ] || flatpak kill $APP_ID 2>/dev/null || true' EXIT

cat > "$OUT/session.sh" <<'SESSION'
set -euo pipefail
set_key() { $GSETTINGS set "$APP_ID" "$1" "$2"; }
set_key welcome-shown true
set_key refresh-on-startup true
set_key color-scheme force-dark
gio launch "$ENTRY"
window=
for second in $(seq 60); do
  window=$(xdotool search --onlyvisible --name Wirespan 2>/dev/null | tail -1 || true)
  [ -n "$window" ] && break
  # On a busy machine gio now and then quits before its request has left
  # (GNOME, which keeps running, doesn't). The bus writes down each one.
  if [ "$second" = 10 ] && ! grep -q "Activating service name='$APP_ID'" "$OUT/app.log"; then
    echo "the bus never got the request; clicking again"
    gio launch "$ENTRY"
  fi
  sleep 1
done
[ -n "$window" ] || { echo "a click on the icon opens no window"; exit 1; }
sleep 12
xdotool getwindowgeometry "$window"
eval "$(xdotool getwindowgeometry --shell "$window")"
import -window root "$OUT/1-window.png"
# Today in the sidebar, then its one article.
xdotool mousemove $((X + 120)) $((Y + 88)) click 1; sleep 3
import -window root "$OUT/2-feed.png"
xdotool mousemove $((X + 420)) $((Y + 90)) click 1; sleep 6
import -window root "$OUT/3-article.png"
# The article pane on its own: its words, and how bright its empty lower
# half is, 0 to 1.
convert "$OUT/3-article.png" -crop $((WIDTH * 48 / 100))x$((HEIGHT * 85 / 100))+$((X + WIDTH * 52 / 100))+$((Y + HEIGHT / 10)) \
  +repage "$OUT/4-pane.png"
convert "$OUT/4-pane.png" -colorspace Gray -negate -resize 250% png:- | tesseract - - > "$OUT/words.txt" 2>/dev/null
convert "$OUT/4-pane.png" -gravity South -crop 90%x45%+0+0 +repage \
  -colorspace Gray -format '%[fx:mean]' info: > "$OUT/brightness.txt"
SESSION
export APP_ID OUT ENTRY GSETTINGS
grep -H ^Exec "$ENTRY" "${ENTRY%/applications/*}/dbus-1/services/$APP_ID.service"
xvfb-run -a -s "-screen 0 1400x900x24" dbus-run-session -- bash "$OUT/session.sh" \
  > "$OUT/app.log" 2>&1 || { tail -40 "$OUT/app.log"; exit 1; }

echo "--- log"; tail -40 "$OUT/app.log"
echo "--- requests"; cat "$OUT/requests.log"
grep -q "GET /feed.xml" "$OUT/requests.log" || { echo "the feed was never fetched"; exit 1; }
! grep -i "panicked" "$OUT/app.log" || exit 1
echo "--- on screen"; grep . "$OUT/words.txt"
grep -q "read the news" "$OUT/words.txt" || { echo "the article isn't on screen"; exit 1; }
echo "article brightness: $(cat "$OUT/brightness.txt")"
awk '{ exit !($1 < 0.35) }' "$OUT/brightness.txt" || { echo "the article is light in dark mode"; exit 1; }
echo "ok"
