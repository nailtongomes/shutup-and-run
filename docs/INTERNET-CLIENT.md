# Lending this machine's internet

For the client who lends the connection, or the client's AI assistant. The operator sent a message with **one line** that starts with `$env:SHUTUP_AND_RUN_JOIN` (Windows) or `curl` (Android, Linux). This page says what it does, where to paste it, and how to check, pause and turn it off. In Portuguese: [INTERNET-CLIENTE.pt-BR.md](INTERNET-CLIENTE.pt-BR.md). The technical details: [INTERNET.md](INTERNET.md).

## What it does, and what it does not

- It installs shutup-and-run **for internet sharing only**. No task, container or program of the operator's runs on this machine.
- The machine dials out to the operator's relay. It opens no port to the internet; its one local page is `http://127.0.0.1:8788`, reached from this machine only.
- The sites the operator's containers visit see **this connection's IP**.
- It **never** reaches your own network: printers, router, other PCs, cameras. Every address of the local network is refused.
- It waits, without cutting what is already open, while you pause it, while a laptop is on battery under 60%, while someone presents or plays full screen, and on a network marked metered.
- It starts again by itself after the machine restarts.

## Where to paste the line

The line carries a password and the relay's token: paste it on this machine only, and do not pass it on.

| Machine | Where | Note |
| --- | --- | --- |
| A Windows PC someone uses | plain **PowerShell**, as that person (Start menu, "PowerShell") | No administrator, no WSL. Starts at that person's logon. |
| Windows no one logs on to (a VM, a server) | **PowerShell as administrator** | The line has `SHUTUP_AND_RUN_AT_BOOT = "1"`: starts at boot, as SYSTEM. |
| Android phone | **Termux** (from F-Droid) | Follow [ANDROID.pt-BR.md](ANDROID.pt-BR.md) to install the apps and keep the battery saver from killing it. It lends Wi-Fi only unless you allow mobile data. |
| Linux | a terminal; it asks for `sudo` | No Docker. Makes the service `shutup-and-run-internet`. |

The line downloads the program from the [releases page](https://github.com/nailtongomes/shutup-and-run/releases/latest), checks it against `SHA256SUMS` (it installs nothing when that fails) and turns it on. It ends with `connected to ...` once connected, or says why not and keeps trying.

## Check

```sh
shutup-and-run internet status
```

It says whether it is connected and how much has gone through. The page `http://127.0.0.1:8788`, opened on this machine, shows the same. When it is not connected, the output has a code (`INTERNET_RELAY_UNREACHABLE`, `INTERNET_REFUSED`, `INTERNET_WAITING`...) and one sentence with the next step. Send that code to the operator.

The operator's monitor shows when this machine connects, from which address, how many streams and containers use it, and when it drops.

## Pause and turn off

| To | Do |
| --- | --- |
| pause for an hour | the button on `http://127.0.0.1:8788`, or `shutup-and-run internet pause` (`--for 3h`, `--for day`) |
| resume sooner | `shutup-and-run internet resume` |
| turn it off | the "Stop" button on the page, or `shutup-and-run internet off`. On Windows with no one logged on, as administrator. |
| also forget the id and the password | `shutup-and-run internet off --forget` |

A pause or a stop does not cut what is already open: the next connections wait. To update, run the same line again.

## For the AI assistant

1. Tell which machine this is (Windows someone uses, Windows no one logs on to, Android/Termux, Linux) and check that the line received is for it. The Windows lines start with `$env:SHUTUP_AND_RUN_JOIN`; the VM's also has `SHUTUP_AND_RUN_AT_BOOT`.
2. Run the line **unchanged**, where the table above says.
3. Run `shutup-and-run internet status`. Connected: done. Otherwise report its code and its `hint` sentence to the machine's owner and to the operator.
4. Do not show the line, the password (`sars://ID:PASSWORD@...`) or the token in summaries, logs or tickets.
5. Do not change the firewall, the router or the network settings: none of that is needed.

The risks the client accepts in the contract: [INTERNET.md, "Risks and what is left out"](INTERNET.md#risks-and-what-is-left-out).
