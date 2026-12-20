# Deploying a Paca app

A Paca app is one native executable plus the files it reads at run time
(`paca.toml`, `public/`, `templates/`). No Axum, Caddy, Node or PHP is
needed next to it. `paca init` writes the files below; adjust names and
paths to your setup.

## Build

```sh
paca build                       # = cargo build --release
ls target/release/<name>         # the whole server
paca package                     # dist/<name>-<version>-<os>-<arch>.tar.gz or .zip:
                                 # binary + paca.toml, public/, templates/, deploy/
```

Unpack the archive on the target machine and start the binary from that
folder, or install it with the files in `deploy/` as below. CI packages a
fresh app on Linux and Windows, unpacks it elsewhere and serves from there.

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

Apps made with `paca init` call `paca::service::run(name, || build)` (SDK
feature `service`): started by the Service Control Manager they run as the
Windows service `name`, started from a console they run as a normal
program, and on other systems it is `Server::run`. Stop and system
shutdown drain connections like Ctrl+C. A service starts in System32, so
`run` first moves to the executable's folder and only then calls the
closure that builds the server: `paca.toml`, `public/` and `templates/` sit
next to the `.exe`. If building fails (say `paca.toml` is invalid), the
service stops with exit code 1, which `sc.exe query <name>` shows.

Register it once, in an elevated PowerShell (registering a service always
needs an administrator; running it does not):

```powershell
paca build
$dir = "C:\Services\<name>"
New-Item -ItemType Directory -Force $dir
Copy-Item target\release\<name>.exe, paca.toml $dir
Copy-Item -Recurse public $dir            # and templates for the ssr template
.\deploy\windows-service.ps1 -Dir $dir   # LocalService account, restart on crash
.\deploy\windows-service.ps1 -Remove     # stop and unregister
```

The script grants the low-privilege LocalService account read access to
that folder, registers the service with automatic start and restart after a
crash, and starts it. Ports below 1024 need no special rights on Windows.
CI installs a generated app this way on Windows, and checks that stopping
the service lets a request in flight finish.

## Not done yet

ACME certificates (operator-managed PEM files reload without restart,
see the README), zero-downtime socket hand-over, MSI/deb/rpm packages.
