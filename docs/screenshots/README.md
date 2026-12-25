# Screenshot sources

The [README](../../README.md) shows Crema running on Linux. The images are PNG captures of the application window. They show the [editor](editor.png), [grid](grid.png), and [comparison view](compare.png) with the same nine photos.

The photographs come from the U.S. National Park Service. Each source page on Wikimedia Commons identifies the photograph as public domain in the United States. The numbers below match the filenames in the grid.

| Photo | Source | Credit |
| --- | --- | --- |
| 01 Many Glacier | [Sunrise at Many Glacier](https://commons.wikimedia.org/wiki/File:Sunrise_at_Many_Glacier_%28995eb22d-1dd8-b71b-0bef-cb8eeaf1a0f5%29.jpg) | NPS / Tim Rains |
| 02 Grand Teton | [Morning Light on Grand Teton](https://commons.wikimedia.org/wiki/File:Morning_Light_on_Grand_Teton_%2840323150280%29.jpg) | Grand Teton National Park, NPS / Adams |
| 03 Hidden Lake | [Hidden Lake](https://commons.wikimedia.org/wiki/File:Glacier_hidden_lake.jpg) | National Park Service |
| 04 Beaver Creek | [Beaver Creek sunrise](https://commons.wikimedia.org/wiki/File:Beaver_Creek_sunrise_%2829077812134%29.jpg) | NPS / Tobiason |
| 05 Schwabacher Landing | [Late spring reflection at Swabacher Landing](https://commons.wikimedia.org/wiki/File:Late_spring_reflection_at_Swabacher_Landing_%2829058708520%29.jpg) | NPS / Tobiason |
| 06 Lake McDonald | [Lake McDonald](https://commons.wikimedia.org/wiki/File:Glacier_lake_mcdonald.jpg) | National Park Service |
| 07 Teton Range | [Sunrise on Teton Range during winter](https://commons.wikimedia.org/wiki/File:Sunrise_on_Teton_Range_during_winter_%28fcf2ad8b-155d-451f-67af-e13d5a5eaf72%29.jpg) | National Park Service |
| 08 Iceberg Lake | [Iceberg Lake](https://commons.wikimedia.org/wiki/File:Iceberg_Lake_%2833234689765%29.jpg) | NPS / David Restivo |
| 09 Frozen Sunrise | [Frozen sunrise](https://commons.wikimedia.org/wiki/File:Frozen_sunrise_%2832093602901%29.jpg) | NPS / Tobiason |

## Refresh the screenshots

Use [isolated settings and photo copies](../testing.md#drive-the-app-from-a-script). Name each copy using the **Photo** column and the extension `.jpg`, for example `01 Many Glacier.jpg`. Sort by name in a folder called `High Country`. Use the same temporary config and data directories across captures.

1. Create a manual album named **National Parks** with all nine photos. Create a smart album named **Favorites** for five-star photos.
2. Rate the photos in order with `5 5 3 4 5 4 3 4 3`. Pick the first two photos.
3. On Grand Teton, set exposure to +0.25 EV, highlights to -12, and shadows to 32. Leave **Tone** expanded. Wait for writes to finish.
4. Capture the views below. Check that the thumbnails and full-size images have finished rendering. Keep the downloaded photos, config, and sidecars outside Git.

| Capture | Window size | Script after `wait-scan wait-thumbs` |
| --- | --- | --- |
| `editor.png` | 1440 × 764 | `open:1 wait-render wait-thumbs` |
| `grid.png` | 1120 × 858 | `click:1` at thumbnail size 288. From the default size of 192, use `key:cmd+=` three times and `wait-thumbs` first. |
| `compare.png` | 1360 × 624 | `click:0 key:shift+Right key:k wait-render toggle:sync wait-thumbs` |
