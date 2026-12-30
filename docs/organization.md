# Organize your photos

Crema works with photos in their existing folders. Adding a folder or a photo to an album does not copy or move it.

## Add and manage folders

1. Click **+ Add** beside **My Folders**.
2. Choose a folder in the native folder picker.
3. Select the folder in the sidebar to browse it, or choose **All Photos** to browse all configured folders.

Use **…** beside a folder to change **Show Subfolders** or remove the folder from **My Folders**. Removing a folder keeps its photos, sidecars, and manual album memberships.

Folders passed on the command line also become roots. Launch without folder arguments to restore the last source, including an album.

On Linux, Crema asks the desktop portal to open the picker. If the portal is unavailable, it tries Zenity. If neither is installed, start Crema with the folder path. Pressing Escape or clicking **Cancel** leaves the library unchanged.

## Refresh a folder

| What changed | What to do |
| --- | --- |
| You added, moved, or removed files outside Crema | Click **Refresh** to rescan the current folder or album. Switching sources stops the previous scan from adding more photos to the grid. |
| Another editor changed a sidecar | Return to the Crema window. Crema checks known photos and updates fields you are not editing. Use **Refresh** to rescan the whole source. |
| A file was still copying during the scan | Crema checks recently modified files again after a short delay. If a slow copy still looks incomplete, finish copying and click **Refresh**. |
| A drive disconnected | Leave the folder configured. Reconnect the drive and check the status bar. Crema retries waiting saves when the folder returns. Refresh to find new files. |
| A different photo took the same filename | Check the [recovery message](sidecars.md#recover-changes-after-a-crash) before applying pending changes. The replacement has its own edit history. |

If Crema cannot read a sidecar, the photo stays in filename and file type searches. It cannot match a rating, flag, edit status, or keyword filter until Crema can read the sidecar again. Choose **Clear Filter** to see it in its folder and check the warning.

Avoid writing to the same sidecar from two applications at once. If Crema is still saving a rating, a refreshed flag can appear alongside it. A keyword list you are editing stays in place until the writer returns the merged list.

## Add photos to a manual album

1. Click **+ Album** under **Albums** and save a name.
2. Return to a folder or **All Photos**, then select photos in the grid. Use **Cmd** for individual photos or **Shift** for a range.
3. Drag one of the selected photos onto the album in the sidebar. Crema adds the selected group.

An album can contain photos from several folders. Adding the same photo again does not create a duplicate membership.

To use the keyboard or search a long album list, press **Cmd+Option+A** in the grid. You can also right-click a photo and choose **Add to Album…**. The menu acts on the whole selection when the photo is part of it. Search by album name, then click a result. Enter adds the selection when exactly one album matches. Duplicate names remain separate albums, so choose the intended result explicitly.

`Cmd` means Ctrl outside macOS, and Option means Alt.

## Remove photos or an album

Open a manual album, select photos, and choose **Remove from Album**. The photos stay on disk. The sidebar's **Undo Remove from Album** restores the last removal, even after a refresh or a source change. The same button undoes a repair, as [Albums follow photos that move](#albums-follow-photos-that-move) describes, and takes back whichever of the two came last.

This recovery lasts only for the current session and clears when you quit. Photo edit undo is separate.

Use **…** beside an album to rename it or delete its definition. Deleting an album never deletes photos or sidecars.

## Create a smart album

1. Click **+ Smart**.
2. Enter a name and set rules for file type, rating, flag, edit status, filename prefix, or keywords.
3. Save the album.

A photo must match every rule. The grid and smart albums both offer a minimum rating or an exact one. **Only 4 stars** excludes five-star photos, while **4 stars or more** includes them. For example, combine a rating of at least four stars with a picked flag to collect your rated picks. Filename prefixes ignore case. A keyword rule includes that keyword and its descendants, and every keyword rule must match.

Smart albums search the currently configured folders and respect each folder's **Show Subfolders** setting. They cannot accept dragged photos. Changes to edits, ratings, flags, or keywords in Crema update membership. When you return to Crema, refreshed metadata can also change membership. Click **Refresh** to include new files.

Use **…** beside the smart album to edit its rules. Saving rules for the active album updates its visible photos. Grid filters further narrow the displayed photos without changing saved rules.

## Find photos by file type

Choose **All Types** in the grid to open the file type menu. **RAW only** and **JPEG only** show standalone files. Choose **RAW + JPEG** to see pairs. A search for either filename finds the pair. You can also select **HEIC**, **PNG**, or **TIFF**.

A new smart album starts with your current file type, rating, flag, edit status, and keyword filters. **Clear Filter** resets the grid without changing the album.

## Find photos that still need editing

Choose **Edits** and then **Unedited** to see photos with the default set of adjustments. Combine this with **Flagged** and click **+ Smart** to keep a list of picks that still need work. When you edit a photo, it stays open until you move to another photo or return to the grid.

**Edited** matches the pencil badge on a thumbnail. Switching off lens correction counts as an edit. A rating, flag, keyword, or slider value in a disabled section does not. If Crema cannot read the edits or a newer version wrote them, neither list includes the photo. Choose **Any** to remove just this filter.

## Find and edit keywords

Use **Keywords…** in the grid to search and check several keywords. **Apply** shows photos matching every checked keyword. A parent keyword also matches its children. **Cancel** leaves the current filters in place. Neither action writes to the photos or sidecars.

Press `Shift+Cmd+K` to edit keywords on the selection. In the grid, **Done** keeps the changes as one undo step. Press `Cmd+Z` (`Ctrl+Z` on Linux) to undo the batch or a keyword paste, even when the current filter hides the photos. Undo restores only the keywords that changed on each photo.

For long lists, **Find a keyword** searches existing rows and **Previous** and **Next** move between pages. Use **Add** to create a keyword or apply it to more photos.

## Albums follow photos that move

You can rename a folder, or move photos to another folder, in the Finder or a file manager, and a manual album still holds them. Crema repairs a path only when the content of the photo proves which photo it is. It never guesses.

1. When a photo joins an album, and for members that are already there, Crema records in the background what the file holds: its length, its first and last 64 KB, and a hash of every byte. It does so before it searches for missing photos. It reads one file at a time and saves each record as it goes. When it is interrupted, it goes on in the middle of the file it was reading. It does not read a file that is only kept online (a cloud placeholder) or one over 2 GiB, so such a photo cannot be followed. The first run reads every album photo once, which takes a while for a large album or over a network. After you restore photos from a backup or copy the library to another drive, Crema reads both ends of each once more. On a drive or network share that numbers its files anew each time it is mounted, it does that after each mount.
2. Crema checks where the members are when it starts, at **Refresh**, when the window comes to the front, when you open a source, and after you add photos to an album. It does not watch folders.
3. A member is missing only when its folder can be read and the file is not in it, or when its folder is gone while a folder in **My Folders** above it is there. A drive that is ejected, a network share that cannot be reached, a folder in **My Folders** that is missing, and an empty folder left where a drive was mounted are not moves, and Crema changes nothing for the members on them. Neither is another memory card or drive at the same place. Crema records which drive each photo was on, and judges the photo only while that drive is certainly the one that is mounted. Some drives have nothing to tell them apart, such as a FAT card on macOS, and photos on those are never followed.
4. For a missing member whose content was recorded, Crema searches the folders in **My Folders** (with each **Show Subfolders** setting) and the folders of all album members. It compares file length first and reads only the files of that length. The search runs in the background and stops when you ask for another one. It goes no further than 50,000 folders, 500,000 files, 30,000 files read at both ends, or two minutes for finding what to compare. What it has read it remembers until you quit, so the next search does not read it again. A folder that cannot be read stops it when it is one in **My Folders**, and is skipped when it is a subfolder you may not enter. A search that stops early repairs nothing.
5. Exactly one file with the same length, the same ends, and the same hash of every byte repairs the path in each manual album that means this photo. A file that is already in the same album does not count, and neither does a link to the file that was found. A hard link does count as a second file. If the file is moved or changed again while Crema still reads others, nothing is repaired until the next check. Two or more such files, none, or two missing photos with one content and one file between them change nothing, and Crema says so.

A copy beside the original never causes a repair, because the original is still there and no search starts. A file of the same length that cannot be read could be the photo too, so it stops the repair. The ends alone are not enough to prove a photo: a retouched copy of an uncompressed file can share its length and both ends, so the hash of every byte decides.

Crema announces a repair, for example "3 moved photos found again in 2 albums", and **Undo Album Repair** puts the albums back. Crema does not look for those photos again until the same photos are back where the albums have them. It does not look for a photo you moved to the Trash in Crema either, so a copy elsewhere does not take its place. If you put the photo back, Crema follows it again. Another photo of the same name does not count, unless you add it to the album yourself.

A photo stays selected, open, and in its burst when an album follows it. If you rate or edit it after it moved and before Crema noticed, the change waits and is saved beside the photo at its new place. If two albums each held a copy and only one file is left, the changes that wait for both go to that file. Where they differ, those to the photo you had open or selected count. A photo you add to an album after it moved and before Crema noticed is followed there too, if Crema had recorded it for any album. A repair does not close a photo you have open, a dialog, or a running export.

Changing only the capitals of a name counts as a move too, also on a drive that ignores them, as most Macs have.

A RAW and its JPEG are two paths, and each is judged by its own content. A pair that moved together is repaired together because both prove themselves in one folder. If only one is found, that one is repaired and the other is named as missing. An album holds only the RAW of a pair you added from the grid. The pair stays selected and open when the RAW is found again with a JPEG beside it.

A photo edited in place by another program keeps its path, so it stays in its album. Crema records what it holds now the next time it checks, unless what it held before is still somewhere in your folders. That can be a copy you made before editing, or the album's photo that moved while a new one took its name. Crema cannot tell which, so it says so once, the album keeps the name, and Crema does not follow that photo any further. This also holds for two frames of a burst with the same size and time that swapped names.

Move a photo's sidecar with it. Crema does not bring back a sidecar that was left behind, so the photo opens without its rating and edits.

A photo that went missing before Crema recorded it cannot be proven. The album's warning names it and, when a file of the same name is in the folders Crema looks at, says where, but nothing is changed. Add that file to the album yourself if it is the photo.

## Keep albums and settings safe

Back up `config.toml` to keep your folder list, album definitions, and manual memberships. On macOS it is in `~/Library/Application Support/crema/`. On Linux it is in `$XDG_CONFIG_HOME/crema/`, or `~/.config/crema/` when that variable is unset. `CREMA_CONFIG_DIR` overrides this directory.

Ratings, flags, keywords, and edits live in [XMP sidecars](sidecars.md). Back up those files with the photos too. Copying photos and sidecars alone does not transfer your albums.

Manual membership uses file paths, and Crema follows a photo that moved. A member that cannot be found stays recorded and appears in the album's warnings. A manual album can still open its remaining photos after you remove their parent folder from **My Folders**.

Crema also keeps `album-keys.log` in its data folder (`~/.local/share/crema/` on Linux, `~/Library/Application Support/crema/` on macOS, or `CREMA_DATA_DIR`). It records what each album photo held, which is how Crema finds a photo again after it moves. Back it up with `config.toml`. Without it, photos that move later are not followed until Crema has recorded them again, which it does by itself while they are where the album says. A file that cannot be read whole is never emptied. Crema keeps it as `album-keys-unread-1.log`, starts a new one with whatever could be read, and tells you.

Settings saves run in order. Crema reports failures and offers a retry, and waits for the settings writer when quitting normally. It also asks before it quits when it could not write `album-keys.log`, because a photo you moved to the Trash could then be replaced by a copy in its albums. If organization data uses an unsupported format, Crema preserves it and disables album changes rather than overwriting it.
