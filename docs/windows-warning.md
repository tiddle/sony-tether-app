# Why Windows warns you

Windows shows a warning the first time you run `tether-app.exe`:

> **Windows protected your PC.** Microsoft Defender SmartScreen prevented an unrecognised
> app from starting. Running this app might put your PC at risk.

You then have to click **More info**, and **Run anyway**.

This is expected, and it is not a virus warning. Here is what it means, what we are doing
about it, and how to be sure you have the file we published.

## What it is

Windows marks every file you download from the internet with a flag — the "mark of the
web". When such a file is run, SmartScreen checks what it knows about the program: who
signed it, and how many people have run it without complaint.

`tether-app.exe` is **not digitally signed**, so the answer is "nobody vouches for this,
and Windows has not seen it before", and the warning is what follows. It says nothing about
what the program does.

You can confirm the lack of a signature yourself. Right-click `tether-app.exe` →
**Properties** → **Digital Signatures**. The tab is empty, because there is no signature
to show.

## Running it, safely

Two steps, and the first one is worth the thirty seconds.

**1. Check the download is the file we published.** Every release lists a SHA256 sum in its
notes. In PowerShell, in the folder you unzipped:

```powershell
Get-ChildItem .\tether-app-*-windows-x86_64.zip | Get-FileHash -Algorithm SHA256
```

The value must match the one in the release notes. If it does not, do not run it: download
it again, and tell us if it still differs.

**2. Clear the mark of the web.** Either unblock the zip before extracting:

```powershell
Unblock-File .\tether-app-*-windows-x86_64.zip
```

Or, if you have already extracted it, unblock the executable:

```powershell
Unblock-File .\tether-app.exe
```

Or click through: **More info** → **Run anyway**. Nothing is installed, so this does not
weaken anything on the machine — it tells Windows about this one file.

## If Windows Defender names a threat instead

That is a different screen, and a different situation: SmartScreen says "unrecognised",
Defender says the file *is* malicious. If you see a red screen naming a threat — most
plausibly a false positive from bundling Sony's networking libraries — **do not run it**,
and tell us what it accused and which file. We would rather chase a false positive than
have you run something you were told not to.

## What we are doing about it

Code signing is the real fix: a certificate binds the program to a named publisher, and
SmartScreen stops complaining. It costs money, and the options are not equal:

| Route | What it costs | Notes |
|---|---|---|
| **Microsoft Artifact Signing** (formerly Trusted Signing) | A monthly Azure subscription, with a monthly quota of signatures and a per-signature price beyond it. Check the current pricing page | Microsoft-managed, so no private key to look after. Requires identity validation |
| **A commercial certificate** (OV or EV) from a certificate authority | Typically a few hundred a year, renewing | OV builds a reputation over downloads; EV historically earned trust immediately, though Microsoft has changed this over time — confirm before paying the difference |
| **SignPath Foundation** | Free for open-source projects | **Probably not available to us.** Their conditions say a project "may not contain any proprietary, non open-source component", and our releases bundle Sony's Camera Remote SDK runtime. The app-only package built without Sony's files might qualify, but that package cannot tether |
| **Document it and leave it unsigned** | Nothing | What we do today. Works, and costs everybody a warning and a checksum check |

Until one of these is in place, the warning stands, and this page is the answer to it.

## Why not just avoid the warning

Some projects ask users to disable SmartScreen, or to run from a folder Windows does not
check. Both are bad advice: the first weakens the machine for every program, and the second
teaches people to click through security warnings without reading them. Clicking **More
info** on one file you have verified is the honest version of the same thing.
