"""Caesar: an example hscope extension written with G-Python.

Everything you say in chat is Caesar-shifted before it reaches the server.
Click "Open" on the extension in hscope to choose the shift or switch it off.

The same settings can be changed from chat (these are never sent):
    :caesar 13     set the shift
    :caesar off    stop shifting
    :caesar on     start shifting again

Messages starting with ':' are left alone, so game commands like :sit still work.
"""

import queue
import sys
import tkinter as tk

from g_python.gextension import Extension
from g_python.hmessage import Direction, HMessage

extension_info = {
    "title": "Caesar",
    "description": "Caesar-shifts everything you type in chat",
    "version": "1.1",
    "author": "hscope",
}
# use_click_trigger: hscope shows an "Open" button that opens our window.
extension_settings = {"use_click_trigger": True}

# G-Python insists on -p. Default to hscope's port so a plain run works too.
args = sys.argv if any(a in ("-p", "--port") for a in sys.argv) else sys.argv + ["-p", "9092"]

ext = Extension(extension_info, args, extension_settings, silent=True)

# Shared between the packet thread and the window.
state = {"shift": 3, "enabled": True}
ui_requests = queue.Queue()  # "show", from the packet threads to the window


# --- the cipher -------------------------------------------------------------

def caesar(text: str, shift: int) -> str:
    out = []
    for ch in text:
        if "a" <= ch <= "z":
            out.append(chr((ord(ch) - ord("a") + shift) % 26 + ord("a")))
        elif "A" <= ch <= "Z":
            out.append(chr((ord(ch) - ord("A") + shift) % 26 + ord("A")))
        else:
            out.append(ch)
    return "".join(out)


def handle_command(text: str) -> None:
    arg = text[len(":caesar"):].strip().lower()
    if arg == "off":
        state["enabled"] = False
    elif arg == "on":
        state["enabled"] = True
    elif arg.lstrip("-").isdigit():
        state["shift"] = int(arg) % 26
        state["enabled"] = True
    else:
        ext.write_to_console("usage: :caesar <shift> | on | off")
        return
    ext.write_to_console("now " + ("shift {}".format(state["shift"]) if state["enabled"] else "off"))


def on_chat(message: HMessage) -> None:
    packet = message.packet
    text = packet.read_string(encoding="utf-8")  # the message is the first value

    if text.lower().startswith(":caesar"):
        handle_command(text)
        message.is_blocked = True  # keep the command out of the room
        return
    if not state["enabled"] or text.startswith(":"):
        return
    packet.replace_string(6, caesar(text, state["shift"]), encoding="utf-8")


def on_connection_start() -> None:
    names = ext.packet_infos[Direction.TO_SERVER] if ext.packet_infos else {}
    if "Chat" not in names:
        ext.write_to_console("hscope has no name for the outgoing chat packet yet; chat will not be shifted")


# --- the window -------------------------------------------------------------

BLUE, BLUE_DARK, PANEL, INK, SOFT = "#1e7295", "#0f465e", "#eceae0", "#1b1b1b", "#6a6860"
GREEN, GREEN_DARK, RED, RED_DARK = "#4bb53f", "#2a6e22", "#d0332c", "#821b16"


class CaesarWindow:
    def __init__(self, root: tk.Tk):
        self.root = root
        root.title("Caesar")
        root.configure(bg=PANEL)
        root.resizable(False, False)
        root.protocol("WM_DELETE_WINDOW", root.withdraw)  # closing just hides it

        title = tk.Frame(root, bg=BLUE, highlightbackground=BLUE_DARK, highlightthickness=1)
        title.pack(fill="x", padx=8, pady=(8, 4))
        tk.Label(title, text="Caesar cipher", bg=BLUE, fg="white", font=("Verdana", 11, "bold"), anchor="w").pack(fill="x", padx=8, pady=4)

        body = tk.Frame(root, bg=PANEL)
        body.pack(fill="both", padx=12, pady=4)

        # On / off.
        self.toggle = tk.Button(body, font=("Verdana", 10, "bold"), fg="white", relief="flat", bd=0, width=16, pady=4,
                                cursor="hand2", command=self.flip)
        self.toggle.grid(row=0, column=0, columnspan=2, sticky="w", pady=(4, 10))

        # Shift.
        row = tk.Frame(body, bg=PANEL)
        row.grid(row=1, column=0, columnspan=2, sticky="w")
        tk.Label(row, text="Shift letters by", bg=PANEL, fg=INK, font=("Verdana", 9)).pack(side="left")
        self.shift = tk.IntVar(value=state["shift"])
        tk.Spinbox(row, from_=1, to=25, width=4, textvariable=self.shift, font=("Verdana", 10), wrap=True,
                   command=self.shift_changed).pack(side="left", padx=6)
        self.shift.trace_add("write", lambda *_: self.shift_changed())

        # Try it.
        tk.Label(body, text="Try it", bg=PANEL, fg=INK, font=("Verdana", 9, "bold")).grid(row=2, column=0, sticky="w", pady=(12, 2))
        self.sample = tk.StringVar(value="Hello Hotel!")
        tk.Entry(body, textvariable=self.sample, width=34, font=("Verdana", 10)).grid(row=3, column=0, columnspan=2, sticky="we")
        self.result = tk.Label(body, bg="white", fg=INK, font=("Verdana", 10), anchor="w", width=34,
                               highlightbackground=INK, highlightthickness=1, padx=4, pady=3)
        self.result.grid(row=4, column=0, columnspan=2, sticky="we", pady=(4, 0))
        self.sample.trace_add("write", lambda *_: self.refresh())

        tk.Label(body, text="In chat: :caesar 13, :caesar on, :caesar off", bg=PANEL, fg=SOFT,
                 font=("Verdana", 8)).grid(row=5, column=0, columnspan=2, sticky="w", pady=(10, 8))

        self.shown = (None, None)
        self.refresh()

    def flip(self):
        state["enabled"] = not state["enabled"]
        self.refresh()

    def shift_changed(self):
        try:
            value = int(self.shift.get())
        except (tk.TclError, ValueError):
            return  # half-typed number
        if 1 <= value <= 25:
            state["shift"] = value
            state["enabled"] = True
        self.refresh()

    def refresh(self):
        on = state["enabled"]
        self.toggle.configure(text="Shifting: ON" if on else "Shifting: OFF",
                              bg=GREEN if on else RED, activebackground=GREEN_DARK if on else RED_DARK)
        shift = state["shift"] if on else 0
        self.result.configure(text=caesar(self.sample.get(), shift) or " ")
        self.shown = (state["shift"], on)

    def show(self):
        self.root.deiconify()
        self.root.lift()
        self.root.attributes("-topmost", True)
        self.root.after(200, lambda: self.root.attributes("-topmost", False))
        self.root.focus_force()

    def poll(self):
        if ext.is_closed():  # hscope stopped us
            self.root.destroy()
            return
        while not ui_requests.empty():
            if ui_requests.get_nowait() == "show":
                self.show()
        # Settings may have changed from chat.
        if self.shown != (state["shift"], state["enabled"]):
            if self.shift.get() != state["shift"]:
                self.shift.set(state["shift"])
            self.refresh()
        self.root.after(150, self.poll)


# --- start ------------------------------------------------------------------

ext.intercept(Direction.TO_SERVER, on_chat, "Chat")
ext.intercept(Direction.TO_SERVER, on_chat, "Shout")
ext.on_event("connection_start", on_connection_start)
ext.on_event("double_click", lambda: ui_requests.put("show"))  # hscope's "Open" button

try:  # crisp text on high-DPI screens
    import ctypes
    ctypes.windll.shcore.SetProcessDpiAwareness(1)
except Exception:
    pass

root = tk.Tk()
root.withdraw()  # hidden until "Open" is clicked
window = CaesarWindow(root)
if "--show" in sys.argv:
    root.after(0, window.show)

ext.start()
ext.write_to_console("ready. Click Open to change the shift.")
window.poll()  # only once connected: it closes the window when hscope disconnects us
root.mainloop()
