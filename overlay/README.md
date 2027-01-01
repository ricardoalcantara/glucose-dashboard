# Overlay

A small always-on-top window that shows the current glucose, the last 12 hours and the one-hour forecast, and raises system notifications on the way down. It runs on the desktop and only reads `GET /api/v1/readings`. The interface is in Portuguese.

It is informational. It is not a medical device and it does not replace the sensor's own alarms.

## Alerts

| State | Window | Notification |
| --- | --- | --- |
| Falling | yellow border and arrow | no |
| Fast drop at 120 mg/dL or below | blinks orange, larger | yes |
| 90 or below | yellow | yes |
| 80 or below | orange, larger | yes |
| 70 or below | blinks red, largest | yes, with sound |
| No reading for 10 minutes, or no answer from the server | grey, `SEM DADOS` | yes |

- A fast drop is 10 mg/dL or more in 5 minutes, or the sensor's `SingleDown` arrow.
- Each threshold notifies once per descent and is armed again after climbing 5 mg/dL above it. At 70 or below it repeats every 10 minutes.
- A failed request is tolerated for 90 seconds. A rejected `API_KEY` shows at once.

Drag the window with the left button. The right button opens a menu with a test alert and the option to close it.

## Install

Each release has the packages `glucose-overlay-<tag>-linux-x86_64.tar.gz` and `glucose-overlay-<tag>-windows-x86_64.zip`, with a `SHA256SUMS` file.

On the first run the overlay creates its configuration file and waits. Fill in the server address and the same `API_KEY` the server uses; saving is enough, no restart is needed.

| System | File |
| --- | --- |
| Linux | `~/.config/glucose-overlay/config.env` |
| Windows | `%APPDATA%\glucose-overlay\config.env` |

| Variable | Default | Meaning |
| --- | --- | --- |
| `SERVER_URL` | `http://127.0.0.1:8080` | Dashboard origin. Plain HTTP only |
| `API_KEY` | required | The dashboard's `API_KEY` |
| `POLL_SECONDS` | `30` | Seconds between requests, from 1 to 120 |

### Start with the Linux session

```bash
install -Dm755 glucose-overlay ~/.local/bin/glucose-overlay
install -Dm644 glucose-overlay.service ~/.config/systemd/user/glucose-overlay.service
systemctl --user daemon-reload
systemctl --user enable --now glucose-overlay
```

On Wayland the window runs through XWayland, which the desktop must provide.

### Open from the applications menu

`glucose-overlay.desktop` adds the overlay to the applications menu, to open it again after closing it. It starts the service above, so install that first. Opening it twice does not create a second window.

```bash
install -Dm644 glucose-overlay.desktop ~/.local/share/applications/glucose-overlay.desktop
```

### Reopen by itself

`glucose-overlay-reopen.timer` is optional. Every 5 minutes of the clock (10:00, 10:05 and so on) it opens the overlay again if it was closed, so closing the window only hides it for a while. It also needs the service.

```bash
install -Dm644 glucose-overlay-reopen.timer ~/.config/systemd/user/glucose-overlay-reopen.timer
systemctl --user daemon-reload
systemctl --user enable --now glucose-overlay-reopen.timer
```

## Build

Rust 1.88 or newer. On Linux the ALSA headers are also needed (`libasound2-dev` on Debian and Ubuntu).

```bash
cargo test --locked
cargo build --release --locked
```
