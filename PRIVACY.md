# Panel Seven privacy policy

Last updated: 13 December 2026

This is the detailed Panel Seven policy. The public MO Apps policy is
<https://mo-apps.net/privacy/#panel-seven>.

Panel Seven is a local Windows utility. It has no accounts, no telemetry, no
analytics, no advertising, and it does not make network requests.

## What Panel Seven accesses

Panel Seven reads the following information from the local PC to draw its tabs and
carry out the actions you request:

- **System:** CPU, GPU and memory usage, uptime, process count and the names of
  running processes.
- **Disks:** volume letters, disk model and bus type, free space, read/write
  throughput, and SMART/NVMe health, temperature and lifetime counters.
- **Network:** adapter names, link speed, and local download/upload byte
  counters. Panel Seven does not capture packet contents.
- **Power:** battery/AC state, charge level, time remaining and the active power
  plan.
- **Appearance:** the Windows accent colour, the current app theme, and the
  `.theme` files you select.
- **Clipboard:** the current text clipboard and a local history of recent text
  entries, when clipboard history is enabled. Clipboard history is enabled by
  default and can be turned off in the **Tools** tab.
- **Location:** the city you choose from the built-in list. Its latitude and
  longitude are stored locally to calculate sunrise and sunset. Panel Seven does
  not use the Windows location service and does not contact a weather or time
  service.

## How the information is used

The information is used only to render the panel, calculate local metrics, apply
the theme or power action you requested, and provide clipboard history. It is
not sold, shared, transmitted or used for advertising or profiling.

## Where data is stored

Panel Seven stores its settings and clipboard history in plain JSON files:

```text
Portable build:
%APPDATA%\PanelSeven\settings.json
%APPDATA%\PanelSeven\clipboard.json

Store package (Windows redirects the folder into the package store):
%LOCALAPPDATA%\Packages\MO-Apps.PanelSeven_5j5pww6wyqrs6\LocalCache\Roaming\PanelSeven\settings.json
%LOCALAPPDATA%\Packages\MO-Apps.PanelSeven_5j5pww6wyqrs6\LocalCache\Roaming\PanelSeven\clipboard.json
```

The gear button opens whichever folder applies. Uninstalling the package removes
the app but does not delete these files. You can clear clipboard history from
**Tools**, and you can delete the folder at any time to remove all Panel Seven
data.

## Clipboard warning

Clipboard history can contain passwords, tokens, personal messages and other
sensitive text. It is stored locally in plain text. Turn it off in **Tools** if
you do not want Panel Seven to keep it, and clear the history after copying
sensitive material.

## Microsoft Store

If you install Panel Seven from the Microsoft Store, Microsoft may collect
installation, update and Store usage information under the
[Microsoft Privacy Statement](https://privacy.microsoft.com/). That data is
handled by Microsoft, not by Panel Seven. Panel Seven itself does not send telemetry
to Microsoft or anyone else.

## Children

Panel Seven is a general-purpose system utility and is not directed at children. It
does not knowingly collect information from anyone.

## Changes

If a future version adds network access, accounts, telemetry or a new category
of local data, this policy will be updated before that version is released. The
current policy applies to the version distributed with it.

## Contact

Questions or privacy reports can be opened at
[github.com/mohannad-mamo/panel-seven/issues](https://github.com/mohannad-mamo/panel-seven/issues).
