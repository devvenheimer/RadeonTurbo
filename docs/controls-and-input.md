# Controls and input

`RadeonTurbo.exe` and the [Series S helpers](launchers/README.md) use automatic prompts and set `LARP_NO_MODS=1` by default. Keyboard, mouse, Xbox and native PlayStation input work without a mod. Connect the controller before launching so the game can choose its button icons.

## Keyboard and mouse

Wait for startup compilation to finish, then **left-click inside the window** to capture the mouse. **F10** opens settings and releases capture. **Alt+Tab** also releases it.

In `auto` mode, a physical controller takes priority while active. Mouse and keyboard input returns after 300 ms of controller inactivity or immediately on disconnect. A sampled short button press can be held for the next reading for up to 100 ms. Use `LARP_CONTROLS=mnk` for keyboard and mouse or `LARP_CONTROLS=pad` to disable mouse capture.

### Classic PC bindings

These bindings assume the game's **Default** controller scheme.

| Action | Default Key / Mouse Button | Xbox Equivalent |
|---|---|---|
| **Move / Steer** | `W` `A` `S` `D` | Left Stick |
| **Camera Look / Aim** | **Mouse Movement** | Right Stick |
| **Shoot / Accelerate (Gas)** | **Left Mouse Button** *(or `X`)* | Right Trigger (`RT`) |
| **Aim / Brake / Reverse** | **Right Mouse Button** *(or `Z`)* | Left Trigger (`LT`) |
| **Sprint** | `Shift` | `L3` |
| **Confirm / Accept** | `Enter` | `A` |
| **Jump / Handbrake** | `Space` | `A` |
| **Crouch / Back** | `Ctrl` / `Backspace` | `B` |
| **Melee** | `B` | `X` |
| **Interact / Enter or Exit Vehicle** | `F` or `E` | `Y` |
| **Weapon / Item Wheel** | Hold `Tab` | Left Bumper (`LB`) |
| **Next Inventory Panel** | Middle click while holding `Tab` | `LB` + `RB` |
| **Take Cover** | `Q` or middle click | Right Bumper (`RB`) |
| **Cycle Weapons / D-Pad Left-Right** | **Mouse Scroll Wheel** | D-Pad Left / Right |
| **Look Behind** | `C` | Right Stick Click (`R3`) |
| **Focus / Special** | `CapsLock` (`focus` in `controls.ini`) | Left + Right Stick Click (`LS+RS`) |
| **Phone / D-Pad** | `T` for phone, arrow keys for D-pad | D-Pad Up / Down / Left / Right |
| **Map** | `M` or `V` | View |
| **Pause** | `Esc` or `P` | Menu |
| **Settings Menu** | **`F10`** | — |
| **Performance Overlay** | **`F9`** | — |
| **Borderless Window Toggle** | **`Alt + Enter`** | — |

### Profiles and custom bindings

In **F10 → Controls**, choose **Classic PC**, **Modern PC** or **Custom**. Picking a preset replaces the bindings and keeps mouse options. Editing a binding switches the layout to Custom.

For manual edits, close the game and copy [controls.example.ini](controls.example.ini) to `<runtime-folder>\controls.ini`. The GUI and helpers start the renderer with that working directory. Back up any existing file, set `profile = custom` when editing mappings, then restart. If a change appears to be ignored, search the session log for `loaded custom controls.ini`. A copy under `bin\` or beside `Rat.exe` can take precedence. For a direct launch, set `LARP_CONTROLS_INI` to the full file path to select it explicitly.

Some INI keys describe the emulated button. For example, `sprint` sends Xbox A, `crouch` sends L3 and `reload` sends B. Use the action table above to match those buttons to gameplay. Adjust `sensitivity`, `ads_sensitivity`, `invert_y` and `wheel_invert` in the INI. While captured, **[** and **]** adjust sensitivity.

**F10 → Picture → Export settings** writes `larp-settings-export.ini` beside `settings.ini`. Import settings can restore profiles, mouse options and custom bindings. Paths and memory budgets are excluded. Options fixed by launch arguments or environment variables are skipped.

### Driving, flying and puzzles

- **Driving** — Classic PC enables `keyboard_driving`. Use **W/S** for gas and brake, **A/D** to steer, **Space** for the handbrake and **Shift/Ctrl** to lean. **G** sounds the horn, **Q** opens the radio or vehicle menu and **H** toggles headlights. Set `vehicle_auto_center = 0` to leave the camera where you point it.
- **Flying** — In the pilot seat, use **W/S** or **Num8/Num5** to pitch, **A/D** or **Num4/Num6** to roll, and **Q/E** or **Num7/Num9** for yaw. **Num+/Num−** or the left/right mouse buttons control throttle. **Space** or **Num0** fires and **G** toggles landing gear. Turn on NumLock. Set `flight_mouse = 1` for mouse pitch and roll. These vehicle hooks target build `1.0.2.1`.
- **Puzzle drag** — Hold **R** or **Mouse5** for the right stick, or **Mouse4** for the left stick. Move the mouse in the indicated direction, hold still to keep the angle or trace a circle to rotate. Release to center the stick. Adjust `left_stick_drag`, `right_stick_drag` and `stick_drag_range` (default 400 mouse counts) as needed.

## Button prompts

`LARP_PROMPTS=auto` selects key caps with `mnk` or no connected pad, PlayStation symbols with a detected PlayStation pad, and Xbox icons otherwise. This choice is made once at startup. A late connection can work while the old icons remain.

For a [direct CLI launch](environment-variables.md), set the desired options in the same PowerShell session before running the renderer. The GUI and helpers clear inherited `LARP_*` values.

```powershell
$env:LARP_CONTROLS = 'mnk'
$env:LARP_PROMPTS = 'keys'
```

Use `pad` with `playstation` or `xbox` to force the corresponding controller prompts.

## DualSense, DualSense Edge and DualShock 4

Connect via USB or Bluetooth. Close DS4Windows and Steam Input if a controller appears twice or input is intercepted. The native HID reader works alongside XInput. Look for `PlayStation pad connected` in the session log. DualSense features depend on the controller, transport and game build.

- **Triggers and light bar** — The GUI requests `LARP_DS_TRIGGERS=1`. Supported effects include adaptive L2/R2 resistance, the vehicle throttle notch, rumble and dynamic lighting. Adjust intensity and color in **F10 → Controls → Pad** or use `LARP_DS_TRIGGER_STRENGTH` and `LARP_DS_LIGHTBAR` on a direct launch.
- **USB haptics** — With the four-channel DualSense USB audio endpoint available, the game can send actuator audio on channels 3–4. Adjust `LARP_DS_HAPTICS` and `LARP_HAPTICS_GAIN_DB` (0 to +14 dB, default +8 dB). The built-in speaker stays silent.
- **Touchpad** — On build `1.0.2.1`, drag with one finger to pan the map, pinch with two to zoom and swipe during gameplay for D-pad taps. `LARP_DS_TOUCHPAD=map` limits gestures to the map. `split` also maps the right-half click to Menu and left to View. `off` disables gestures and leaves the physical View click available.

## Xbox and SDL controllers

XInput supports Xbox-compatible controllers. For a Switch Pro, an 8BitDo controller outside XInput mode or another generic USB/Bluetooth pad, place a compatible 64-bit Windows `SDL3.dll` (3.4 or newer) beside `<runtime-folder>\bin\Series-S-Renderer\Rat.exe`. For direct launches, `LARP_SDL_PATH` can name a separate folder containing the DLL. Restart and check the `host pads` lines in the session log.

If SDL starts, it takes over gamepad input. For native DualSense triggers and light bar effects, move the optional SDL DLL out of the renderer folder and restart with no SDL path override.

### Nintendo button labels

SDL maps buttons by position. On a Nintendo pad the bottom button marked B normally acts as Xbox A. To match the printed letters, swap A/B and X/Y in the SDL mapping. For a Switch Pro controller over Bluetooth or USB, set the following in PowerShell and start the renderer or helper from that same session.

```powershell
$env:SDL_GAMECONTROLLERCONFIG = "0500b7e67e0500000920000000006803,Nintendo Switch Pro Controller,a:b1,b:b0,back:b4,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b5,leftshoulder:b9,leftstick:b7,lefttrigger:a4,leftx:a0,lefty:a1,rightshoulder:b10,rightstick:b8,righttrigger:a5,rightx:a2,righty:a3,start:b6,x:b3,y:b2,misc1:b11,`n0300b7e67e0500000920000000006803,Nintendo Switch Pro Controller,a:b1,b:b0,back:b4,dpdown:h0.4,dpleft:h0.8,dpright:h0.2,dpup:h0.1,guide:b5,leftshoulder:b9,leftstick:b7,lefttrigger:a4,leftx:a0,lefty:a1,rightshoulder:b10,rightstick:b8,righttrigger:a5,rightx:a2,righty:a3,start:b6,x:b3,y:b2,misc1:b11,"
```

Other controllers have different GUIDs. Use their own mapping and exchange the same four entries. To restore positional buttons, close that PowerShell session or run `Remove-Item Env:SDL_GAMECONTROLLERCONFIG` before the next launch.
