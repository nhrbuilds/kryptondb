# mgx launch video

| Cut | Canvas | Length |
| --- | --- | --- |
| [X](mgx-launch-x.mp4) | 1920 × 1080, 16:9 | 26 seconds |
| [LinkedIn](mgx-launch-linkedin.mp4) | 1080 × 1350, 4:5 | 29 seconds |
| [Instagram Reels](mgx-launch-reel.mp4) | 1080 × 1920, 9:16 | 19 seconds |

All cuts use the mgx wordmark, readable on-screen copy, and quiet movement sound effects only. There is no music or rhythmic bed. The Reel uses its own pacing and reserves space for the app’s controls. The exports are 30 fps MP4s with H.264 video and AAC audio. [X upload specs](https://help.x.com/en/using-x/x-videos) · [LinkedIn upload specs](https://www.linkedin.com/help/linkedin/answer/a7494039) · [Meta Reels framing guide](https://en-gb.facebook.com/business/ads-guide/update/video/instagram-reels/outcome-engagement/video)

The terminal animation replays the branch command and URI from [demo.json](demo.json). A local mgx process loaded one fixture document, and PyMongo updated it in the branch and read it back from both databases. The lifecycle cards illustrate manual drop and TTL expiry. The 1,000-branch scene represents the documented local density run with a 10,000-document seed. [Benchmark setup](../../README.md#performance-evidence)

## Render again

From the repository root, use Python 3 with Pillow and NumPy, Fontconfig with Noto Sans and DejaVu Sans Mono, and FFmpeg with libx264.

```sh
python3 assets/launch/render.py x
python3 assets/launch/render.py linkedin
python3 assets/launch/render.py reel
```

The renderer uses the saved recording by default. To refresh it, build mgx and run the capture script with PyMongo installed. The script starts its own localhost instance on port 27027 by default.

```sh
cargo build --locked -p mgx-cli
python3 assets/launch/capture-demo.py target/debug/mgx
```
