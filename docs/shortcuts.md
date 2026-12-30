# Keyboard shortcuts

Press `?` or `Cmd+/` for help. On Linux, use `Ctrl` for `Cmd` and `Alt` for `Option`. **Browse** means the grid, viewer, or Compare. An open tool, text field, or dialog can take priority.

In the grid, rating and flag changes apply to the selection. In Compare they apply to the focused side. On the [Bursts page](culling.md), they apply to the focused frame.

To review one photo at a time, select a photo in the grid or viewer and hold `Shift` while rating or flagging. Crema moves to the next photo in the order you saw before the change, even when sorting by rating. If the current photo drops out of a filter, Crema advances only once. Press the key again for each photo.

| Where | Key | Action |
| --- | --- | --- |
| Browse | `0` to `5` | Rate, or clear the rating with `0` |
| Browse | `P`, `X`, `U` | Flag, reject, unflag |
| Grid, Viewer | `Shift+0` to `Shift+5` | Clear or set the rating of one selected photo and advance once |
| Grid, Viewer | `Shift+P`, `Shift+X`, `Shift+U` | Pick, reject, or unflag one selected photo and advance once |
| Browse | Left, Right | Previous or next photo |
| Browse | `Home`, `End` | First or last photo |
| Browse | `F` | Cycle through flagged, unrated, rejected, unflagged, and all photos |
| Browse | `K` | Compare two selected pictures |
| Browse | `Cmd+E` | Export the selection |
| Browse | `Backspace`, `Delete` | Move to Trash |
| Browse | `Shift+Cmd+C`, `Shift+Cmd+V` | Copy edits, paste edits |
| Browse | `Alt+Shift+Cmd+V` | Paste Special |
| Browse | `Shift+Cmd+P` | Presets |
| Browse | `Shift+Cmd+R` | Paste the most recent edit |
| Browse | `Shift+Cmd+K` | Edit keywords on the selection |
| Browse | `Alt+Cmd+C`, `Alt+Cmd+V` | Copy keywords, paste keywords |
| Browse, People & Pets, Bursts | `Alt+Cmd+S` | Show or hide the sidebar |
| Browse, Crop, Masks, Spots, People & Pets, Bursts | `Cmd+Q` | Quit |
| Grid | Arrows, `Shift`+arrows | Move, extend the selection |
| Grid | `PageUp`, `PageDown` | Move one page |
| Grid | `Esc` | Clear the selection |
| Grid | `Enter` | Open in the viewer |
| Grid | `Cmd+A`, `Shift+Cmd+A` | Select all, deselect all |
| Grid | `Cmd+I` | Invert the selection among visible photos |
| Grid | `Cmd+F` | Search file names |
| Grid | `Cmd+L` | Clear the filter |
| Grid | `Cmd+Z` | Undo the latest paste, rotation, grid rating, flag, keyword edit, or Bursts change |
| Grid, Bursts | `Shift+Cmd+Z` or `Cmd+Y` | Redo what Undo just changed. In Bursts, only steps from those bursts are available |
| Grid | `Cmd+=`, `Cmd+-` | Larger, smaller thumbnails |
| Grid | `Cmd+Option+A` | Add the selection to an album |
| Grid | `O`, `Shift+O` | Cycle through name, capture date, modified date, rating, and file size. Reverse the current sort |
| Grid | `G` | Show the bursts among the photos shown, or among the selected photos |
| Bursts | Left, Right | Previous, next frame |
| Bursts | Up, Down | Same frame of the previous, next burst |
| Bursts | `Home`, `End` | First or last frame |
| Bursts | `A` | Pick the suggested frame and reject the unmarked frames of its burst |
| Bursts | `0` to `5`, `P`, `X`, `U` | Rate, pick, reject, unflag the frame in focus |
| Bursts | `Enter`, `Esc` | Open the frame, back to the grid |
| Bursts | `Cmd+Z` | Undo the last flag or rating given here. Continue undoing these changes in the grid |
| Viewer | `Enter`, `Esc` | Back to the grid |
| Viewer | `C` | Crop tool. `Enter` or `C` finishes, `Esc` cancels, `X` swaps orientation |
| Grid, Viewer, Crop | `[`, `]` | Rotate left or right by a quarter turn. In the grid this turns every selected photo |
| Viewer | `S` | Spot removal |
| Spot removal | `[`, `]` | Smaller, larger spot |
| Spot removal | `O` | Show the circles |
| Spot removal | `Delete`, `Backspace` | Delete the selected spot |
| Spot removal | `Esc`, `Enter`, or `S` | Close spot removal |
| Viewer | `M` | Masks |
| Masks | `[`, `]` | Smaller, larger brush |
| Masks | `X`, or hold `Option` or `Alt` | Switch between painting and erasing |
| Masks | `O` | Show where the mask applies |
| Masks | `Delete`, `Backspace` | Delete the selected mask |
| Masks | `Esc`, `Enter`, or `M` | Close the masks |
| Viewer, Compare, Masks, Spots | `\` | Show originals while held, on both sides in Compare |
| Viewer, Compare | `J` | Toggle clipping warnings on all visible photos |
| Viewer | `I` | Switch between the Info and Edit panels |
| Viewer | `Cmd+K` | Focus the keyword field |
| Viewer | `R` | Switch between the RAW and JPEG of a pair |
| Viewer | `Cmd+U` | Auto adjust tone and color |
| Viewer, Masks, Spots | `Cmd+Z`, `Shift+Cmd+Z` or `Cmd+Y` | Undo, redo |
| Viewer, Compare, Masks, Spots | `Cmd+=`, `Cmd+-` | Zoom in or out |
| Viewer, Compare, Masks, Spots | `Cmd+0`, `Cmd+1`, `Cmd+2` | Fit, 100%, 200% |
| Compare | `Tab` | Focus the other side |
| Compare | `S` | Toggle synchronized zoom and pan |
| Compare | `Shift+S` | Swap left and right |
| Compare | `Esc` | Leave compare |

See the [editing guide](editing.md) for tool behavior and [the keymap](../crates/crema-app/src/keymap.rs) for the bindings that generate in-app help.
