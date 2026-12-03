<p align="center"><img src="assets/logo.png" width="128" alt="hscope logo"></p>

<h1 align="center">hscope</h1>

hscope shows you the packets the Habbo desktop (AIR) client sends and receives,
and runs extensions that can change them. It works like
[G-Earth](https://github.com/sirjonasxx/G-Earth) and runs the same G-Python
extensions.

- **Live packet log.** Every packet in both directions, named and decoded.
- **Extensions.** G-Python extensions can watch, edit, block and send packets.
  Extensions can have their own window.
- **Packet names stay current.** When the Habbo client updates, hscope fetches
  the matching names from [Sulek](https://sulek.dev) automatically.
- **No setup.** Pick your hotel, click Connect and start the game.

> **Use at your own risk.** Habbo's terms of service don't allow third-party
> tools. Using hscope could get your account banned. hscope is an independent
> project and isn't affiliated with or endorsed by Sulake.

## Requirements

- Windows 10 or 11
- The Habbo desktop client, installed through the Habbo Launcher
- [Python 3](https://www.python.org/downloads/) with G-Python, but only if you
  want to use extensions: `pip install g-python`

## Getting started

1. Run `hscope.exe` and allow it to run as administrator. hscope needs
   administrator rights to read the game's encryption key from memory and to
   point the game at hscope.
2. Choose your **Hotel**.
3. Click **Connect**.
4. Start Habbo from the Habbo Launcher.

Once you enter a room, the status bar shows **"decrypting"** and packets in
both directions appear in the log. Click a packet to see its contents.

When you click **Disconnect** or close hscope, it removes the hosts-file entry
and stops any running extensions. If hscope crashes while connected, open it
and click **Connect** then **Disconnect** to clean up. Until you do, the
game can't connect without hscope.

## Extensions

Click **Extensions** to open the panel, then:

- Click **Open folder** and put an extension's `.py` file there.
- Click **Run** to start an extension. Click **Open** to show its window, if it
  has one.

hscope includes an example, [`extensions/caesar`](extensions/caesar/caesar.py).
It applies a Caesar cipher to everything you type in chat, and its window lets
you set the shift or switch it off.

To write your own extensions, see [extensions/README.md](extensions/README.md).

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
