<p align="center"><img src="assets/logo.png" width="128" alt="hscope logo"></p>

<h1 align="center">hscope</h1>

hscope shows you the packets the Habbo desktop (AIR) client sends and receives,
and runs extensions that can change them. It works like
[G-Earth](https://github.com/sirjonasxx/G-Earth) and runs the same G-Python
extensions.

- **Live packet log.** Every packet in both directions, named and decoded.
- **Extension store.** Install reviewed extensions with one click. They can
  watch, edit, block and send packets, and can have their own window.
- **Your own extensions.** hscope runs G-Python scripts, the same kind G-Earth
  runs.
- **Packet names stay current.** When the Habbo client updates, hscope fetches
  the matching names from [Sulek](https://sulek.dev) automatically.
- **No setup.** Pick your hotel, click Connect and start the game.

> **Use at your own risk.** Habbo's terms of service don't allow third-party
> tools. Using hscope could get your account banned. hscope is an independent
> project and isn't affiliated with or endorsed by Sulake.

## Requirements

- Windows 10 or 11
- The Habbo desktop client, installed through the Habbo Launcher
- [Python 3](https://www.python.org/downloads/), if you want to use
  extensions. hscope installs everything else each extension needs.

## Getting started

1. Run `hscope.exe` and allow it to run as administrator. hscope needs
   administrator rights to read the game's encryption key from memory and to
   point the game at hscope.
2. Choose your **Hotel**.
3. Click **Connect**.
4. Start Habbo from the Habbo Launcher.

Once you enter a room, the status bar shows **"decrypting"**. The **Packets**
tab then shows packets in both directions. Click a packet to see its contents.

When you click **Disconnect** or close hscope, it removes the hosts-file entry
and stops any running extensions. If hscope crashes while connected, open it
and click **Connect** then **Disconnect** to clean up. Until you do, the
game can't connect without hscope.

## Extensions

On the **Extensions** tab:

- **Store** lists extensions that were reviewed for
  [the hscope store](https://github.com/h-scope/hscope-store). Click
  **Install**, then start the extension from **My extensions**.
- **My extensions** shows what's installed and what's running. Click **Run** to
  start an extension, and **Open** to show its window if it has one.

Extensions run without administrator rights, even though hscope itself has
them. Clicking **Disconnect** stops all running extensions.

The store's first extension is **Caesar**
([source](extensions/caesar/caesar.py)). It applies a Caesar cipher to
everything you type in chat, and its window lets you set the shift or switch
it off.

**Translator** ([source](extensions/translator/translator.py)) has two
switches. One shows other people's chat in English when it's in another
language. The other translates what you say into a language you pick before
it's sent. Translations come from Google Translate, so the chat text is sent
there.

To write your own extension and publish it to the store, see
[extensions/README.md](extensions/README.md).

## Building from source

Install [Rust](https://rustup.rs), then:

```
cargo build --release
```

The program is built to `target\release\hscope.exe`.

## How it works

The AIR client encrypts what it sends with RC4. hscope points the game's
server address at itself through the hosts file. It passes the connection
through to the real server unchanged until the encryption handshake finishes.
Then it finds the client's RC4 state in the game's memory and decrypts the
stream. From that point, each packet goes through the extensions, and hscope
encrypts it again before sending it to the server. Packets from the server to
the client aren't encrypted.

## License

[MIT](LICENSE)
