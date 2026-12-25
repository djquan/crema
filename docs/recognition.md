# Find people and pets

Crema can group your photos by who is in them. It is off until you turn it on. Everything runs on your computer, and your photos never leave it. The only thing Crema uses the network for is downloading models, from huggingface.co, after you click **Download**.

## Turn it on

1. Click **Settings** at the bottom of the sidebar.
2. Turn on **Recognize people**, **Recognize cats and dogs**, or both.
3. Click **Download**. Crema checks each file against a checksum built into the app and refuses one that differs.

Crema then looks through every folder under **My Folders** in the background, and the status bar shows how far it is. You can keep working, or quit and let it carry on next time. New photos are looked at when a folder is opened or refreshed.

| Model | Download | For |
| --- | --- | --- |
| Small | 39 MB | People. Recommended |
| Large | 261 MB | People. Slower, names fewer faces, and is wrong a little less often |
| Cats and dogs | 104 MB | Telling pets apart, and finding birds, horses, sheep, cows, elephants, bears, zebras, and giraffes by kind |

The model behind the **Subject** mask is a separate 115 MB, with its own switch in Settings. It looks at a photo only when you click **+ Subject**.

Without a network on that computer, put the files in the `models` folder yourself, under the names in `crates/crema-library/src/models.rs`. The same checksums apply.

## Name them

Open **People & Pets** in the sidebar. **Who Is This?** shows everyone seen in at least two photos who has no name yet. Type a name and press Enter. Typing a name that exists adds those photos to it, which is how to join two groups of the same person.

Click someone with a name to check their photos:

- **Looks Like Them** holds the faces Crema matched. Answer **Yes** or **No**, or confirm them all.
- **Not Them** takes a confirmed face back. Crema does not offer it for that name again.

A person's matches count as theirs at once. A pet's count only after you confirm them.

Click a name in the sidebar to see only their photos. The rating, flag, keyword, and file name filters narrow them further.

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

All three are in `~/Library/Application Support/crema/` on macOS and `$XDG_DATA_HOME/crema/` on Linux, usually `~/.local/share/crema/`. `CREMA_DATA_DIR` overrides the folder. Nothing is written beside your photos, into sidecars, or into exports.

`sightings/` holds numbers computed from faces, which can identify a person. **Delete Models and Data** in Settings turns recognition and the **Subject** mask off, and removes Crema’s logs in `sightings/` and model files in `models/`, including unfinished downloads. It leaves unrelated files alone and reports links or busy files that prevent cleanup. Existing masks and names stay. Delete `people.toml` to remove the names too. Back that file up if naming everyone again would hurt.
