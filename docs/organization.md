# Organize your photos

Crema works with photos in their existing folders. Adding a folder or a photo to an album does not copy or move it.

## Add and manage folders

1. Click **+ Add** beside **My Folders**.
2. Choose a folder in the native folder picker.
3. Select the folder in the sidebar to browse it, or choose **All Photos** to browse all configured folders.

Use **…** beside a folder to change **Show Subfolders** or remove the folder from **My Folders**. Removing a folder keeps its photos, sidecars, and manual album memberships.

Click **Refresh** after changes made outside Crema. Missing folders appear in scan warnings and remain configured, so you can reconnect a drive and refresh.

Folders passed on the command line also become roots. Launch without folder arguments to restore the last source, including an album.

## Add photos to a manual album

1. Click **+ Album** under **Albums** and save a name.
2. Return to a folder or **All Photos**, then select photos in the grid. Use **Cmd** for individual photos or **Shift** for a range.
3. Drag one of the selected photos onto the album in the sidebar. Crema adds the selected group.

An album can contain photos from several folders. Adding the same photo again does not create a duplicate membership.

To use the keyboard or search a long album list, press **Cmd+Option+A** in the grid. You can also right-click a photo and choose **Add to Album…**; the menu acts on the whole selection when the photo is part of it. Search by album name, then click a result. Enter adds the selection when exactly one album matches. Duplicate names remain separate albums, so choose the intended result explicitly.

`Cmd` means Ctrl outside macOS, and Option means Alt.

## Remove photos or an album

Open a manual album, select photos, and choose **Remove from Album**. The photos stay on disk. The sidebar's **Undo Remove from Album** restores the last removal, even after a refresh or a source change.

This recovery lasts only for the current session and clears when you quit. Photo edit undo is separate.

Use **…** beside an album to rename it or delete its definition. Deleting an album never deletes photos or sidecars.

## Create a smart album

1. Click **+ Smart**.
2. Enter a name and set rules for rating, flag, filename prefix, or keywords.
3. Save the album.

A photo must match every rule. For example, combine a rating of at least four stars with a picked flag to collect your rated picks. Filename prefixes ignore case. A keyword rule includes that keyword and its descendants, and every keyword rule must match.

Smart albums search the currently configured folders and respect each folder's **Show Subfolders** setting. They cannot accept dragged photos. Changes to ratings, flags, or keywords in Crema update membership. Use **Refresh** for changes made by another app.

Grid filters further narrow the displayed photos without changing saved rules. Use **…** beside the smart album to edit its rules. Saving rules for the active album updates its visible photos.

## Keep albums and settings safe

Back up `config.toml` to keep your folder list, album definitions, and manual memberships. On macOS it is in `~/Library/Application Support/crema/`. On Linux it is in `$XDG_CONFIG_HOME/crema/`, or `~/.config/crema/` when that variable is unset. `CREMA_CONFIG_DIR` overrides this directory.

Ratings, flags, keywords, and edits live in [XMP sidecars](sidecars.md). Back up those files with the photos too. Copying photos and sidecars alone does not transfer your albums.

Manual membership uses file paths. External moves and renames do not repair membership automatically. Add the photo at its new location to the album. Missing members remain recorded and appear in scan warnings. A manual album can still open its remaining photos after you remove their parent folder from **My Folders**.

Settings saves run in order. Crema reports failures and offers a retry, and waits for the settings writer when quitting normally. If organization data uses an unsupported format, Crema preserves it and disables album changes rather than overwriting it.
