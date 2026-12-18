# Fonts

| File | Font | Source | License |
|---|---|---|---|
| `IBMPlexMono-*.ttf`, `IBMPlexSansCondensed-*.ttf` | IBM Plex, unmodified | [IBM/plex](https://github.com/IBM/plex) releases `@ibm/plex-mono@2.5.0`, `@ibm/plex-sans-condensed@2.3.1` | SIL OFL 1.1, `LICENSE-IBM-Plex.txt` |
| `NotoSansCJKsc-Regular.otf` | Noto Sans CJK SC, subset to the characters the app shows | Debian bookworm `fonts-noto-cjk`, cut by `tools/subset_cjk.sh` | SIL OFL 1.1, `LICENSE-Noto-CJK.txt` |

The Noto subset is a Modified Version under the OFL. Noto Sans CJK has no
Reserved Font Name, so the subset keeps its name. Rebuild it with
`tools/subset_cjk.sh` after changing a translation.
