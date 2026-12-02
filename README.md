<div align="center">
  <img src="https://source.sekairedux.com/SekaiREDUX/sekai-redux/raw/branch/dev/emu.png" alt="WONDERHOY!" width="150" />
  <h1>Sekai REDUX!</h1>
</div>

### This README is unfinished, hello early viewers

Sekai REDUX (or `sekai-redux` if you're a dev :P) is a rust implementation of the PJSK EN 6.1.5 servers (though in theory should work in other ~6.0.0 versions unless I missed something).

## Quick Start

```sh
cp config.example.json config.json
cargo build --release --locked
```

Get the suite master files for 6.1.5 EN using [twintail](https://github.com/yilanwuyu/twintail) (thank you @yilanwuyu and @L3m0n-Cao!), then import them with the CLI. (Check the twintail repo for info on how to use it)

```sh
./target/release/sekai-redux import-master config.json ../suitemasterfile
```

Start REDUX and open [the admin console](http://127.0.0.1:8787/admin).

```sh
export SEKAI_REDUX_ADMIN_TOKEN="$(openssl rand -hex 32)" # or anything you want lol
./target/release/sekai-redux serve config.json
```

## Bundle modification setup

Install Python **3.14**, ffmpeg, git, and dotnet 10.

You'll need to clone [rg_converters](https://github.com/UntitledCharts/rg_converters) for these:

```sh
python3 -m venv .song-import-venv
.song-import-venv/bin/python -m pip install -r tools/bundle_editor/requirements.txt
.song-import-venv/bin/python -m pip install ../rg_converters
.song-import-venv/bin/python tools/bundle_editor/setup_vgaudio.py

export SEKAI_REDUX_SONG_PYTHON="$PWD/.song-import-venv/bin/python"
export SEKAI_REDUX_THUMBNAIL_PYTHON="$PWD/.song-import-venv/bin/python"
export SEKAI_REDUX_VGAUDIO_DLL="$PWD/tools/bundle_editor/.vgaudio/VGAudioCli.dll"
```

Then run the server again.

### Prepare data from captures

Import the capture from `sekai-forward-proxy`:

```sh
./target/release/sekai-redux import-en-seed config.json ../sekai.log
./target/release/sekai-redux import-en-bootstrap config.json ../sekai.log
```

These create `data/en-seed.json` and `data/en-bootstrap.json`. These are only used for initial user registration, there's probably a better way of doing this and getting rid of official dump requirement, but this is still alpha software so bear with me :3

## Logging

Set `request_log` to something like this to enable debug logging.

```json
"request_log": { "max_body_bytes": 1048576 }
```

This is useful in case the client throws an error and you have no clue what's wrong (and the error isn't something deep in the code :P)

If you wanna stop terminal spam:
```sh
RUST_LOG=info ./target/release/sekai-redux serve config.json | tee redux-http.log
```

## Managing imported data

In **Client data** and under **Published versions**, select **Increment data version** after you change master data or **Increment asset version** after you changed asset data. E.g. `6.1.50.30` --> `6.1.50.31`.

### Units

Don't. Just don't. I'll finish the guide on this when I figure out why it crashes.

### Character validator

Checks whether a `gameCharacter` is valid (a.k.a won't crash in my testing). You might think this is useless but oh boy did it help me a fuck ton
It checks base/support unit, 3D model/costume bs, character profiles, ranks, etc etc etc you get the gist
If there's nothing for that character it will use kaito data as placeholder LOL

TODO: better guide, less snark

### Music editor

Open the music editor tab and pick the song you want. You can edit details, play modes, vocal versions, difficulties, etc. Careful with the bundles for music, if you're making your editor just know it has to be 32 byte aligned. If you want to add more characters to credits, add them to the `outsideCharacters` master table. Don't enable 3DMV unless you have time on your hands.

1. Under "song bundles", choose the platform and the correct bundle slot you want to upload.
2. Download the template bundle & metadata. If you're replacing an existing song it'll download that one, otherwise it'll pick the closest song to use as a template.
3. Open both files in the desktop bundle editor, change what you want, and repack. Make sure you rename the AssetBundle asset in the desktop editor and use the correct formats for everythig, otherwise the client will whitescreen when loading the song.
4. Select the two output files and upload. Make sure to increment the data ver.

### Loading tips

In the "Loading tips" tab, you can switch between the default tips and adding custom tips. I only added support for modifying the text ones for now, I haven't bothered with comics.

## Custom cards and gachas guide

Go to the cards and gachas tab in the admin panel, then:

1. Choose the character, rarity, attribute, release time (leave it at default unless you're sure with what you're doing), and text. When you change the rarity, the server copies the stats and special-training bs from a card at that rarity, preferably the same attrib and character. **Duplicate** creates new IDs for the card params, side stories, etc. Dupes use the template's skill and scenario assets. You can grant the card from the player tab or add it to a gacha.
2. (OPTIONAL IF YOU DON'T WANNA DO GACHAS) Duplicate a gacha to create a standalone banner with its own ID, schedule, pool, featured cards, and crystal costs. Rarity percentages must total 100 (or the client has a hissy fit and dies). If a rarity has a positive rate, it needs at least one card with a positive weight. Featuring a card may or may not make it display (ask me how i know). Increasing the card's weight changes its odds within its rarity. Empty 10 pull cost = 1 pull only
3. If you're insane and want custom assets, change asset bundle name too. Set **Template record ID** to the original card or banner and download the bundle and metadata for each slot. In `bundle_editor`, click the **Card / gacha art** button to replace the images, rename to the target asset name **(THIS IS IMPORTANT OTHERWISE CLIENT WILL NOT PICK UP THE IMAGE)**, then repack.
4. Publish asset version and data version. Client should prompt redownload.

Because SEGA are annoying fucks, the cards have separate bundles for full art, deck thumbnails, cutouts and side stories. You also have to regenerate thumbnails for the cards, either using the one the server generates if you're lazy or a custom 128x128 you can upload. It's under "in-game card thumbnails" in the cards and gachas tab. (Unitypy required, see below)

## Dashboard images

The dashboards show images of the cards in players' decks. You need unitypy installed in a venv for this to work, since i'm too lazy to make a rust unity parser.

```sh
python3 -m venv .thumbnail-venv
.thumbnail-venv/bin/python -m pip install UnityPy==1.25.4
export SEKAI_REDUX_THUMBNAIL_PYTHON="$PWD/.thumbnail-venv/bin/python"
# and that should get the job done
```

## Public content and co-op

For the social buttons and notices, get a capture using the proxy (/api/information) and load it with the CLI:

```sh
./target/release/sekai-redux import-en-information config.json sekai-capture-blahblahblah.log
```

## Diarkis

Coop isn't even close to complete yet, but once its done (or if you have your own diarkis server >:T) you can set `game.diarkis_ticket_url` to the HTTP endpoint of the server. If you verify tokens, set `SEKAI_REDUX_DIARKIS_TOKEN` to the endpoint on your server. You'll get a JSON that has `userId` and `diarkisServerType`. Return JSON with the same `userId`, `udpHost`, `udpPort`, `sid`, `encryptionKey`, `encryptionIv`, and `encryptionMacKey`. 

## Backing up

Backup the `data` folder. This should be obvious. I don't know what else to say here.
(i was forced to add this section, help)

# Credits
HUGE thanks to:
- the [PJSK Projects](https://matrix.to/#/#pjskprojects:extera.xyz) Matrix room for their help and mental support 🙏 y'all the goats
- [Backstage](https://github.com/ryotairi/backstage) as a base for the code
- [sssekai](https://github.com/MetaSekaiLab/sssekai) for assetbundle help
- @KittenTM for logo and css help
- My old projects for like half the JS code
