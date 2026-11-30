# Even Stacks: agent-driven setup

Instead of walking the user through a manual checklist (enable virtualization →
install Docker → start it → verify), Even hands this prompt to the user's agent
running in Even. The agent detects the OS and does the whole setup on the
machine, only stopping for the one thing software can't fix (firmware
virtualization, which is a BIOS setting).

## Where this plugs in

In the Even Stacks panel, when `docker_status` reports `installed: false` (or the
daemon isn't reachable), show a single **"Set up Even Stacks"** button instead of
manual steps. It launches an agent (via `even_launch_agent`) seeded with the
prompt below. The panel keeps polling `docker_status`; once the daemon is up it
flips to the normal Stacks UI automatically.

## The prompt (handed to the agent verbatim)

> **Set up Docker so Even Stacks can run on this machine.**
>
> First run `docker ps`. If it succeeds, Docker is already working — tell me
> "Even Stacks is ready" and stop. Otherwise detect the OS and follow the
> matching section. Run the commands yourself and explain each step. Only stop to
> ask me if you hit something you genuinely can't resolve safely.
>
> **Windows**
> 1. Check firmware virtualization (PowerShell):
>    `(Get-CimInstance Win32_Processor).VirtualizationFirmwareEnabled`
>    - If `False`: virtualization is OFF in the BIOS/UEFI and can't be changed
>      from Windows. Tell me to reboot into BIOS/UEFI (usually Del/F2/F10 at
>      power-on), enable "Intel Virtualization Technology / VT-x" or AMD "SVM
>      Mode", save and reboot, then re-run this setup. Then stop.
>    - If `True`: continue.
> 2. Enable the Windows features (needs admin; may require a reboot):
>    `wsl --install --no-distribution`
>    (this turns on WSL2 + Virtual Machine Platform). If `wsl` isn't available,
>    use: `dism /online /enable-feature /featurename:VirtualMachinePlatform /all /norestart`.
>    If a reboot is required, tell me to reboot and re-run setup afterward.
> 3. Install Docker Desktop:
>    `winget install Docker.DockerDesktop --accept-package-agreements --accept-source-agreements`
> 4. Start it ("Docker Desktop" from the Start menu, or
>    `Start-Process "C:\Program Files\Docker\Docker\Docker Desktop.exe"`), then
>    poll `docker ps` for up to ~2 minutes while the engine comes up.
> 5. Confirm `docker ps` works, then tell me Even Stacks is ready.
>
> **macOS**
> 1. Install (OrbStack is recommended — lighter and faster than Docker Desktop):
>    `brew install orbstack`  (or `brew install --cask docker`). If Homebrew is
>    missing, install it first (brew.sh).
> 2. Start it: `open -a OrbStack` (or `open -a Docker`). Poll `docker ps` until
>    it succeeds.
> 3. Confirm `docker ps`, then tell me Even Stacks is ready.
>
> **Linux**
> 1. Install: `curl -fsSL https://get.docker.com | sh` (or the distro's
>    docker.io package).
> 2. Allow non-root use: `sudo usermod -aG docker $USER` (needs a log out/in to
>    take effect; until then use `sudo docker`).
> 3. Start the daemon: `sudo systemctl enable --now docker`.
> 4. Confirm `docker ps` (or `sudo docker ps`), then tell me Even Stacks is ready.
>
> If anything you did needs a reboot or re-login before Docker works, say so
> plainly at the end.

## Why agent-driven

- Cross-platform from one entry point — the agent branches per OS instead of us
  shipping three manual checklists.
- Handles the messy real steps (admin, reboot, daemon warm-up) and reports back.
- Degrades honestly: firmware virtualization is the only thing it can't do, and
  it gives exact BIOS instructions instead of silently failing.
- It's Even's model — you describe the goal, your agent does the work.
