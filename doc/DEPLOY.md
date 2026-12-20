# Deploying a Paca app

A Paca app is one native executable plus the files it reads at run time
(`paca.toml`, `public/`, `templates/`). No Axum, Caddy, Node or PHP is
needed next to it. `paca init` writes the files below; adjust names and
paths to your setup.

## Build

```sh
paca build                       # = cargo build --release
ls target/release/<name>         # the whole server
```

Build on the same OS family you deploy to (or cross-compile with Cargo's
usual tools). On Linux the binary links glibc dynamically; build on a
system no newer than the one you deploy to, or use the container image.

## Linux with systemd

`deploy/app.service` is a unit that runs the app as an unprivileged user
with a read-only system view (add `ReadWritePaths=` for folders the app
writes). Each release lives in its own folder and `current` points at the
one to run:

```sh
sudo useradd --system paca
R=/opt/<name>/releases/2026-12-21
sudo mkdir -p $R
sudo cp target/release/<name> paca.toml $R/
sudo cp -r public $R/                     # and templates/ for the ssr template
sudo ln -sfn $R /opt/<name>/current
sudo cp deploy/app.service /etc/systemd/system/<name>.service
sudo systemctl daemon-reload
sudo systemctl enable --now <name>
```

- Stop and restart send SIGTERM: Paca stops accepting, lets requests finish
  (up to `graceful_shutdown_ms`, 30 s by default) and exits. Keep
  `TimeoutStopSec` above that.
- Ports below 1024: uncomment `AmbientCapabilities=CAP_NET_BIND_SERVICE`
  in the unit. Avoid `setcap` on the binary: the capability is lost each
  time the binary is replaced. Behind a load balancer, a high port needs
  neither.
- Behind a load balancer, set `[server.health] ready = "/readyz"` and
  `shutdown_delay_ms` (for example 5000) so the balancer sees 503 and stops
  sending traffic before connections close.

## Upgrade and rollback

Copy the new release next to the old one, switch `current`, restart, and
switch back if the new one does not become ready:

```sh
sudo ln -sfn /opt/<name>/releases/2026-12-22 /opt/<name>/current
sudo systemctl restart <name>
sleep 2; curl -sf http://127.0.0.1:8080/readyz || {
  sudo ln -sfn /opt/<name>/releases/<previous> /opt/<name>/current
  sudo systemctl restart <name>
}
```

A restart drops the listening socket for the time the new process takes
to start (milliseconds for a native binary). Zero-downtime restarts
(socket hand-over) are not implemented yet.

## Container

```sh
docker build -t <name> .
docker run --rm -p 8080:8080 <name>
```

The Dockerfile builds in `rust:1-bookworm`, then copies the binary,
`paca.toml` (listen address changed to `0.0.0.0:8080`), `public/` and
`templates/` into `debian:bookworm-slim`, running as a non-root user.
`docker stop` sends SIGTERM, so connections drain the same way. CI builds
and runs this image for a freshly generated app on every push.

## Windows

The binary runs as a console program: `paca build`, copy the folder,
start `<name>.exe`. Ctrl+C, Ctrl+Break, closing the console and system
shutdown all drain connections. Paca does not register as a Windows
service yet; until it does, run it under a service wrapper you already
use, or as a Scheduled Task "at startup" under a dedicated low-privilege
account. Ports below 1024 need no special rights on Windows.

## Not done yet

ACME certificates (operator-managed PEM files reload without restart,
see the README), Windows service registration, zero-downtime socket
hand-over, packaged installers.
