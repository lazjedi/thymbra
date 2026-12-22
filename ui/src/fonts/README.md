# Fonts

The app bundles its fonts and loads nothing from the network (`docs/spec/ui.md`, *Look*). `../css/fonts.css` declares them.

| File | Font | License |
| --- | --- | --- |
| `roboto-flex-latin.woff2`, `roboto-flex-latin-ext.woff2` | Roboto Flex, axes `opsz` 8–144 and `wght` 100–1000 | SIL Open Font License 1.1, `RobotoFlex-OFL.txt` |
| `roboto-mono-latin.woff2`, `roboto-mono-latin-ext.woff2` | Roboto Mono, `wght` 400–600 | SIL Open Font License 1.1, `RobotoMono-OFL.txt` |
| `material-symbols-rounded.woff2` | Material Symbols Rounded, only the icons below | Apache License 2.0, `MaterialSymbols-LICENSE.txt` |

## Making them again

The files come from the Google Fonts CSS API. Ask with a current browser's `User-Agent`, so that the answer names `woff2` files, and download the files the answer names.

Text fonts, the `latin` and `latin-ext` parts:

```
https://fonts.googleapis.com/css2?family=Roboto+Flex:opsz,wght@8..144,100..1000&family=Roboto+Mono:wght@400..600&display=block
```

Icons: a new icon must be added to `icon_names`, which must stay sorted:

```
https://fonts.googleapis.com/css2?family=Material+Symbols+Rounded:opsz,wght,FILL,GRAD@20..24,400..700,0..1,0&icon_names=add,arrow_back,block,check,close,cloud_off,code,commit,content_copy,contrast,create_new_folder,dark_mode,delete,description,dns,error,event,expand_more,extension,feedback,folder,folder_off,folder_open,front_hand,history,hourglass_top,info,key,language,light_mode,menu,menu_book,note_add,notifications,open_in_new,pending,person,play_arrow,refresh,restart_alt,schedule,settings,skip_next,smart_toy,stop,sync_problem,terminal,verified_user,visibility,visibility_off,warning&display=block
```

An icon that is not in the file shows as its name in letters.
