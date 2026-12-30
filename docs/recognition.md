# Find people and pets

Crema groups photos by the people and animals it recognizes. Recognition starts off. When you choose **Download**, Crema fetches the selected models from Hugging Face and verifies their checksums. It analyzes photos on your computer without uploading them.

## Turn it on

1. Click **Settings** at the bottom of the sidebar.
2. Turn on **Recognize people**, **Recognize cats and dogs**, or both.
3. Click **Download**. Crema checks each file against a checksum built into the app and refuses one that differs.

Crema checks the folders under **My Folders** in the background. The status bar shows progress. You can keep working or quit and resume next time. After adding photos outside Crema, open the folder or click **Refresh**.

| Model | Download | For |
| --- | --- | --- |
| Small | 39 MB | People. Recommended |
| Large | 261 MB | People. Slower, names fewer faces, and is wrong a little less often |
| Cats and dogs | 104 MB | Telling pets apart, and finding birds, horses, sheep, cows, elephants, bears, zebras, and giraffes by kind |

The model behind the **Subject** mask is a separate 115 MB, with its own switch in Settings. It looks at a photo only when you click **+ Subject**.

For offline setup, put the model files in `models/` under the [data directory](../README.md#what-to-back-up). Use the filenames in [the model definitions](../crates/crema-library/src/models.rs). Crema applies the same checksum checks.

## Name them

Open **People & Pets** in the sidebar. **Who Is This?** shows everyone seen in at least two photos who has no name yet. Type a name and press Enter. Typing a name that exists adds those photos to it, which is how to join two groups of the same person.

Select a name to review the matches.

- **Looks Like Them** holds the faces Crema matched. Answer **Yes** or **No**, or confirm them all.
- **Not Them** takes a confirmed face back. Crema does not offer it for that name again.

A person's matches count as theirs at once. A pet's count only after you confirm them.

Click a name in the sidebar to see only their photos. The rating, flag, edit status, keyword, file type, and file name filters narrow them further.

## How sure it is

These figures come from public test photos: 9,164 press photos of 1,680 adults, and 8,363 cropped pictures of 1,393 dogs. Expect less from children, faces in profile, and blurred or tiny faces.

- **People.** With one face confirmed, the small model found 96% of that person's other photos, and 1% of the names it gave were wrong. With three confirmed, it found 98%, and 0.2% were wrong.
- **Dogs.** With one picture confirmed, among 3 dogs it found 88%, and 5% of its matches were wrong. Among 10 dogs, 15% were wrong. This is why pets wait for your answer. Dogs are sometimes taken for another animal, and now and then a tree or a bush is taken for one.
- **Cats** use the same model and have not been measured.

## What is kept, and where

| What | Where |
| --- | --- |
| The names, and the faces you confirmed or refused | `people.toml` |
| What was seen in each photo | `sightings/` |
| The models | `models/` |

These files live in the [data directory](../README.md#what-to-back-up). Recognition results stay out of sidecars and exports. Treat `sightings/` as private because the measurements can identify people.

## Remove recognition data

Choose **Delete Models and Data** in **Settings**. Crema turns off recognition and subject selection and removes its sightings, models, and partial downloads. It reports links or busy files that block cleanup. Unrelated files, existing masks, and names stay in place.

To keep your naming work, back up `people.toml`. To remove the names too, quit Crema before removing that file from the data directory. This leaves your albums and photo edits in place.
