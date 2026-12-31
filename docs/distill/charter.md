# Charter: BarStack

distribution: public

## Goals
- [G1] Groups of icons sit on the Windows 11 taskbar and pop up on one click, as handy as native taskbar icons
- [G2] The user can arrange groups and items easily by dragging
- [G3] Agents add entries from the user's projects through a CLI, and they show up at once with no manual step (no pinning)
- [G4] Nothing of BarStack clutters Alt+Tab

## Core values (what we optimise for)
- [V1] Extremely light: 0% CPU at rest, about 10-15 MB, no unreasonable resource use
- [V2] Extremely smooth popup and motion at the monitor's refresh rate
- [V3] Never disturb the user's work: no stolen focus, no blocked or broken taskbar
- [V4] Survives Explorer restarts, DPI and display changes, sleep and Windows updates

## Constraints
- [C1] Rust on the plain Win32 API (windows crate), one small native app; no web view, no heavy dependency
- [C2] No code injected into Explorer or other processes

## Non-goals
- [N1] Replacing the whole taskbar or shell, docks, system monitors, media players
- [N2] Other operating systems
