# Fonts

The desktop app embeds four variable TrueType fonts through `app.slint` (Q108).
Inter handles small labels and details, Onest handles body text and headings, Unbounded
sets episode numbers, and JetBrains Mono sets the log, folder fields and episode errors.
All include a `wght` axis. Inter also includes an `opsz` axis.
The UI relies on its default optical size.
Each package ships the four SIL Open Font License 1.1 texts (`OFL-*.txt`).

The files come from [google/fonts](https://github.com/google/fonts) at commit
`e7db6ca603fd4862010383ff17ffd6cc4ffac1c0` with axis names separated by hyphens.

| File | Source in google/fonts | Upstream (google/fonts `METADATA.pb`) | `wght` | SHA-256 |
|---|---|---|---|---|
| `Inter-opsz-wght.ttf` | `ofl/inter/Inter[opsz,wght].ttf` | [rsms/inter](https://github.com/rsms/inter) `66647c0bbbe41a850d79d9c76fb13add3378940f` (4.1) | 100–900 | `29160a80ff49ddcab2c97711247e08b1fab27a484a329ce8b813d820dc559031` |
| `Onest-wght.ttf` | `ofl/onest/Onest[wght].ttf` | [simpals/onest](https://github.com/simpals/onest) `8739b1910618a15335e4cc48842052d0ee739ade` (2.001) | 100–900 | `966c5c29b4755da84b6854d5c21dd4eaa2420225d0e9874de602de176d4a9f31` |
| `Unbounded-wght.ttf` | `ofl/unbounded/Unbounded[wght].ttf` | [googlefonts/unbounded](https://github.com/googlefonts/unbounded) `f3ec43228a864a72487e41552e2140efab9884ea` | 200–900 | `323b511be380c8d474ef030686b71aedde501f8d9cd46da558b7c40454372c3f` |
| `JetBrainsMono-wght.ttf` | `ofl/jetbrainsmono/JetBrainsMono[wght].ttf` | [JetBrains/JetBrainsMono](https://github.com/JetBrains/JetBrainsMono) `19371302b95d218af43299bce79ddbddd0bc364d` | 100–800 | `48715a42ec242c21e9f02692891e147d022299a52e48d5e413e1a942193ffeda` |

`https://raw.githubusercontent.com/google/fonts/<commit>/<source>` downloads each one (brackets
URL-encoded as `%5B`/`%5D`). Check variable weights manually on the Skia OpenGL build
at 200, 400 and 800. For Inter and Onest, also compare 450 with 400 and 500, and 650
with 600 and 700. Captions use Inter at 450 and mode titles use Onest at 650.
If Skia ignores the weight axis, switch to static instances per weight (#133).
