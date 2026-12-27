# Installing thumbd on the file server

thumbd makes WTF's thumbnails and reads file metadata on the file server,
next to the disks. Browsing a share then moves a few KB per item over the
network instead of whole EXRs. WTF works without it, making everything
locally as before; with it, WTF asks thumbd first and still falls back to
local work for anything thumbd doesn't serve or while it's down.

These steps assume the server layout from the asset-server doc: Ubuntu,
exports under `/mnt/raid`, the workstation at 192.168.4.26.

## 1. Build (on the workstation)

```sh
cd ~/ai/wtf
deploy/thumbd/build.sh      # Docker; one static binary, about 2 minutes the first time
```

The binary is `target/musl/x86_64-unknown-linux-musl/release/thumbd`. It's
static, so it runs whatever the server's Ubuntu version.

## 2. Copy to the server (run on the workstation)

This sends the files from your WTF checkout to the server's `/tmp`, so it
runs on the workstation, from `~/ai/wtf`:

```sh
cd ~/ai/wtf && scp target/musl/x86_64-unknown-linux-musl/release/thumbd \
    deploy/thumbd/thumbd.toml deploy/thumbd/thumbd.service \
    deploy/thumbd/thumbd-scan.service deploy/thumbd/thumbd-scan.timer \
    wopr:/tmp/
```

`wopr` is the `~/.ssh/config` entry for the server (192.168.4.24, user
brad, SSH on port 2222). With the bare address, ssh tries port 22, which
the server drops, so the copy times out.

## 3. Install (on the server: `ssh wopr`)

thumbd is one static binary: the only other things it uses are `ffmpeg`
and `ffprobe` (both in Ubuntu's `ffmpeg` package).

```sh
ls /tmp/thumbd /tmp/thumbd.toml               # from step 2; "No such file" means step 2 didn't run
sudo apt install ffmpeg                       # if it isn't there already
ffmpeg -hide_banner -encoders | grep -i pfm   # must list pfm (ffmpeg 4.4 or newer), or EXR thumbnails fail
ffmpeg -hide_banner -filters | grep zscale    # should list zscale, or EXR highlights over 1.0 clip

sudo useradd --system --home /var/cache/thumbd --shell /usr/sbin/nologin thumbd
sudo install -d -o thumbd -g thumbd -m 750 /var/cache/thumbd
sudo install -m 755 /tmp/thumbd /usr/local/bin/thumbd
sudo install -m 644 /tmp/thumbd.toml /etc/thumbd.toml
sudo install -m 644 /tmp/thumbd.service /tmp/thumbd-scan.service /tmp/thumbd-scan.timer /etc/systemd/system/
```

Edit `/etc/thumbd.toml`:
- `roots`: the folders thumbd may read. The example lists `assets`,
  `archive` and `project-cold`. Leave private exports (`docs/secure`,
  `media/work-samples`) out: thumbd has no login, so anything that can reach
  it could ask for previews of whatever is under its roots.
- `bind`: the server's LAN address and port.

Check that the `thumbd` user can read the roots (files need to be
world-readable, or put `thumbd` in their group):

```sh
sudo -u thumbd ls /mnt/raid/assets | head
```

If the server's ffmpeg is too old to list `pfm`, or to read the APV codec
(ffmpeg 8 or newer; Ubuntu 24.04 has 6.1), use a static ffmpeg build instead
and point thumbd at it; the system's own stays as it is. Add this under `[Service]` in both
`.service` files:

```ini
Environment=CUSS_FFMPEG=/opt/ffmpeg/ffmpeg CUSS_FFPROBE=/opt/ffmpeg/ffprobe
```

## 4. Start

```sh
sudo systemctl daemon-reload
sudo systemctl enable --now thumbd.service thumbd-scan.timer
journalctl -u thumbd -n 5      # "thumbd 0.1.0 on http://192.168.4.24:8484 serving ..."
```

Allow only the workstation through the firewall (if ufw is on):

```sh
sudo ufw allow from 192.168.4.26 to any port 8484 proto tcp
```

## 5. Check from the workstation

```sh
curl -s http://192.168.4.24:8484/health
# {"ffmpeg":true,"meta_version":1,"roots":[...],"service":"thumbd","version":"0.1.0"}

cd ~/ai/wtf
cargo run --release -p wtf-core --example service -- http://192.168.4.24:8484 <a real file on a share>
# e.g. ~/Projects/archive/Reel2025/output/ComfyUI_00009_.exr:
#   on the server: /mnt/raid/archive/Reel2025/output/ComfyUI_00009_.exr
#   grid    11 KB in 280 ms      (made now; about 1 ms once cached)
#   preview 32 KB in 276 ms
#   meta    8698886 bytes, EXR in 1 ms
```

"not answered" on every line means one of: the file doesn't exist; it
isn't under thumbd's `roots`; the `thumbd` user can't read it; or port
8484 isn't reachable. After one failed connection the client stops asking
for 30 s, so the lines after a timeout come back "not answered" at once.

## 6. Point WTF at it

In WTF's `config.toml` (`~/.config/cuss/wtf/config.toml`):

```toml
[server]
thumb_service = "http://192.168.4.24:8484"
```

NFS mounts are mapped to server paths automatically (the mount says
`192.168.4.24:/mnt/raid/assets`, so `~/assets/x.exr` is
`/mnt/raid/assets/x.exr` there). Only mounts from thumbd's own host are
sent to it. Restart WTF after changing this.

## The first scan

The timer runs `thumbd scan` nightly at 02:00, at idle CPU and disk
priority. It makes a grid thumbnail and the metadata for every file and
sequence under the roots, and skips what's already cached, so after the
first run a scan only costs a stat per item. Previews (the detail panel)
are made the first time someone selects the item. To start the first scan
now instead of waiting:

```sh
sudo systemctl start thumbd-scan.service     # returns when it's done; follow it with:
journalctl -u thumbd-scan -f                 # a progress line a minute
```

Several terabytes can take a night or two. It's safe to stop
(`sudo systemctl stop thumbd-scan`) and run again: it picks up where the
cache left off.

## Updating

Rebuild and copy the binary as in steps 1 and 2 (only `thumbd` this time),
then on the server:

```sh
sudo install -m 755 /tmp/thumbd /usr/local/bin/thumbd
sudo systemctl restart thumbd
```

The cache stays valid, and an existing `/etc/thumbd.toml` keeps working:
new settings have defaults.

- **For WTF's large view (M6):** a thumbd built before M6 answers only grid and preview
  sizes, so WTF makes the large view's pictures itself, reading the whole
  file over the share. After updating, thumbd makes them too. Full
  frames go in `/var/cache/thumbd/full`, up to `full_cache_gb` (default
  20).

- **For WTF's colour views (M6, OCIO):** WTF now asks for EXR and HDR
  thumbnails through its colour view (ACES 1.0 SDR by default) and takes
  thumbd's picture only from a thumbd that says it used that view. Until
  you update, WTF makes those pictures itself (slower over the share, but
  never the wrong look); other files are unaffected. The update also
  re-makes EXR thumbnails once, as they're asked for. Check the server's
  ffmpeg has `zscale` (`ffmpeg -hide_banner -filters | grep zscale`):
  without it, highlights over 1.0 clip in its EXR thumbnails. Ubuntu's
  `ffmpeg` package has it.

## Removing

```sh
sudo systemctl disable --now thumbd.service thumbd-scan.timer
sudo rm /etc/systemd/system/thumbd.service /etc/systemd/system/thumbd-scan.{service,timer} \
        /usr/local/bin/thumbd /etc/thumbd.toml
sudo rm -r /var/cache/thumbd
sudo userdel thumbd
```

thumbd never writes outside `/var/cache/thumbd`, so nothing else needs
cleaning up.
