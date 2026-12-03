# hscope extensions

Extensions add features to hscope. They can read, change, block and send
packets, and they can have their own window. hscope works with
[G-Python](https://github.com/sirjonasxx/G-Python) extensions, the same kind
G-Earth uses.

## Using extensions

The easiest way is the **Store** tab in hscope. It installs an extension and
everything it needs. You only need [Python 3](https://www.python.org/downloads/).

To run a script that isn't in the store:

1. Install G-Python once: `pip install g-python`
2. On the **Extensions** tab, open **My extensions** and click **Open folder**.
   Put the `.py` file there. An extension can also be a folder with
   `<folder>.py` or `main.py` inside it.
3. Click **Refresh**, then **Run**.

Click **Stop** to end an extension. Clicking **Disconnect** stops every
extension that's running. Extensions always run without administrator rights.

hscope keeps packet names up to date by itself. Each time it starts, and each
time you connect, it checks your Habbo client version and downloads the
matching names if the client has updated.

## Writing an extension

```python
import sys
from g_python.gextension import Extension
from g_python.hmessage import Direction

ext = Extension({"title": "Shout", "description": "Uppercases chat",
                 "version": "1.0", "author": "you"}, sys.argv)

def on_chat(message):
    text = message.packet.read_string(encoding="utf-8")
    message.packet.replace_string(6, text.upper(), encoding="utf-8")
    # message.is_blocked = True   # to drop the packet instead

ext.intercept(Direction.TO_SERVER, on_chat, "Chat")   # by name or header id
ext.start()
```

You can refer to packets by name (for example `"Chat"`, `"Shout"` or
`"MoveAvatar"`) or by header number.

### Giving it a window

1. Pass `{"use_click_trigger": True}` as the third argument to `Extension`.
   hscope then shows an **Open** button for your extension.
2. Handle the button with `ext.on_event("double_click", ...)`.

Any Python GUI toolkit works. `caesar/caesar.py` shows a complete version with
tkinter, which comes with Python. It follows these rules:

- Run the window on the main thread. Packet callbacks run on other threads, so
  pass requests to the window through a queue.
- Close the window when `ext.is_closed()` becomes true. That way the extension
  quits when hscope stops it.

### Publishing it

To make your extension available to everyone in the Store, follow the steps in
[the store repository](https://github.com/h-scope/hscope-store#publishing-an-extension).
You add a short listing that points at your code, and the code is reviewed
before it goes live.

### Good to know

- An extension can send to the server only after the hscope status bar shows
  "decrypting".
- An extension has 3 seconds to handle each packet. After that, hscope sends
  the packet on unchanged.
- hscope uses the same port as G-Earth (9092), so close G-Earth first.
- hscope starts scripts with `python`. To use a different Python, set the
  `HSCOPE_PYTHON` environment variable.
