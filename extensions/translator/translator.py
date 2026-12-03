"""Translator: an hscope extension written with G-Python.

Two switches, each on its own:

    Translate chat into English   other people's messages that aren't in
                                  English are shown in English, tagged with
                                  their language, for example "[Spanish] hello".
    Translate what I say          everything you say in chat is translated
                                  into the language you pick before it is sent.

Click "Open" on the extension in hscope to change them. The same settings can
be changed from chat (these are never sent):
    :translate in on|off          translate other people's chat into English
    :translate out <language>     translate what you say, e.g. ":translate out spanish" or "out es"
    :translate out off            stop translating what you say

Messages starting with ':' are left alone, so game commands like :sit still work.

Chat text is sent to Google Translate (translate.googleapis.com) to be
translated. Nothing else is sent anywhere. The settings are saved in
%APPDATA%\\hscope\\extension-data\\translator.json.
"""

import json
import os
import queue
import sys
import threading
import time
import tkinter as tk
import urllib.parse
import urllib.request
from tkinter import ttk

from g_python.gextension import Extension
from g_python.hmessage import Direction, HMessage
from g_python.hpacket import HPacket

extension_info = {
    "title": "Translator",
    "description": "Translates chat into English, and what you say into any language",
    "version": "1.2.0",
    "author": "hscope",
}
# use_click_trigger: hscope shows an "Open" button that opens our window.
extension_settings = {"use_click_trigger": True}

# G-Python insists on -p. Default to hscope's port so a plain run works too.
args = sys.argv if any(a in ("-p", "--port") for a in sys.argv) else sys.argv + ["-p", "9092"]

ext = Extension(extension_info, args, extension_settings, silent=True)

LANGUAGES = {  # every language Google Translate offers
    "Afrikaans": "af", "Albanian": "sq", "Amharic": "am", "Arabic": "ar", "Armenian": "hy",
    "Assamese": "as", "Aymara": "ay", "Azerbaijani": "az", "Bambara": "bm", "Basque": "eu",
    "Belarusian": "be", "Bengali": "bn", "Bhojpuri": "bho", "Bosnian": "bs", "Bulgarian": "bg",
    "Catalan": "ca", "Cebuano": "ceb", "Chichewa": "ny", "Chinese (Simplified)": "zh-CN",
    "Chinese (Traditional)": "zh-TW", "Corsican": "co", "Croatian": "hr", "Czech": "cs",
    "Danish": "da", "Dhivehi": "dv", "Dogri": "doi", "Dutch": "nl", "English": "en",
    "Esperanto": "eo", "Estonian": "et", "Ewe": "ee", "Filipino": "tl", "Finnish": "fi",
    "French": "fr", "Frisian": "fy", "Galician": "gl", "Georgian": "ka", "German": "de",
    "Greek": "el", "Guarani": "gn", "Gujarati": "gu", "Haitian Creole": "ht", "Hausa": "ha",
    "Hawaiian": "haw", "Hebrew": "iw", "Hindi": "hi", "Hmong": "hmn", "Hungarian": "hu",
    "Icelandic": "is", "Igbo": "ig", "Ilocano": "ilo", "Indonesian": "id", "Irish": "ga",
    "Italian": "it", "Japanese": "ja", "Javanese": "jw", "Kannada": "kn", "Kazakh": "kk",
    "Khmer": "km", "Kinyarwanda": "rw", "Konkani": "gom", "Korean": "ko", "Krio": "kri",
    "Kurdish (Kurmanji)": "ku", "Kurdish (Sorani)": "ckb", "Kyrgyz": "ky", "Lao": "lo",
    "Latin": "la", "Latvian": "lv", "Lingala": "ln", "Lithuanian": "lt", "Luganda": "lg",
    "Luxembourgish": "lb", "Macedonian": "mk", "Maithili": "mai", "Malagasy": "mg", "Malay": "ms",
    "Malayalam": "ml", "Maltese": "mt", "Maori": "mi", "Marathi": "mr",
    "Meiteilon (Manipuri)": "mni-Mtei", "Mizo": "lus", "Mongolian": "mn", "Myanmar (Burmese)": "my",
    "Nepali": "ne", "Norwegian": "no", "Odia (Oriya)": "or", "Oromo": "om", "Pashto": "ps",
    "Persian": "fa", "Polish": "pl", "Portuguese": "pt", "Punjabi": "pa", "Quechua": "qu",
    "Romanian": "ro", "Russian": "ru", "Samoan": "sm", "Sanskrit": "sa", "Scots Gaelic": "gd",
    "Sepedi": "nso", "Serbian": "sr", "Sesotho": "st", "Shona": "sn", "Sindhi": "sd",
    "Sinhala": "si", "Slovak": "sk", "Slovenian": "sl", "Somali": "so", "Spanish": "es",
    "Sundanese": "su", "Swahili": "sw", "Swedish": "sv", "Tajik": "tg", "Tamil": "ta",
    "Tatar": "tt", "Telugu": "te", "Thai": "th", "Tigrinya": "ti", "Tsonga": "ts", "Turkish": "tr",
    "Turkmen": "tk", "Twi": "ak", "Ukrainian": "uk", "Urdu": "ur", "Uyghur": "ug", "Uzbek": "uz",
    "Vietnamese": "vi", "Welsh": "cy", "Xhosa": "xh", "Yiddish": "yi", "Yoruba": "yo", "Zulu": "zu",
}
CODE_NAMES = {code.lower(): name for name, code in LANGUAGES.items()}


def language_name(code: str) -> str:
    return CODE_NAMES.get(code.lower(), code)
MAX_CHAT = 100  # Habbo cuts longer messages off


# --- settings ---------------------------------------------------------------

SETTINGS_FILE = os.path.join(os.environ.get("APPDATA", os.path.expanduser("~")), "hscope", "extension-data", "translator.json")
state = {"incoming": True, "outgoing": False, "language": "es", "show_tag": True}
state_lock = threading.Lock()


def load_settings() -> None:
    try:
        with open(SETTINGS_FILE, encoding="utf-8") as f:
            saved = json.load(f)
        for key, default in state.items():
            if isinstance(saved.get(key), type(default)):
                state[key] = saved[key]
    except (OSError, ValueError):
        pass


def save_settings() -> None:
    try:
        os.makedirs(os.path.dirname(SETTINGS_FILE), exist_ok=True)
        with open(SETTINGS_FILE, "w", encoding="utf-8") as f:
            json.dump(state, f, indent=2)
    except OSError:
        pass


def set_setting(key, value) -> None:
    with state_lock:
        state[key] = value
        save_settings()


# --- translating ------------------------------------------------------------

cache = {}  # (text, target) -> (translation, source language)
cache_lock = threading.Lock()
paused_until = [0.0]  # after an error, stop asking Google for a while


def translate(text: str, target: str):
    """Return (translation, detected source language), or None if it failed."""
    key = (text, target)
    with cache_lock:
        if key in cache:
            return cache[key]
    if time.monotonic() < paused_until[0]:
        return None
    url = "https://translate.googleapis.com/translate_a/single?" + urllib.parse.urlencode(
        {"client": "gtx", "sl": "auto", "tl": target, "dt": "t", "q": text})
    try:
        request = urllib.request.Request(url, headers={"User-Agent": "Mozilla/5.0"})
        with urllib.request.urlopen(request, timeout=4) as r:
            data = json.loads(r.read().decode("utf-8"))
        result = ("".join(part[0] for part in data[0] if part and part[0]), str(data[2]))
    except Exception as e:
        paused_until[0] = time.monotonic() + 15
        ext.write_to_console("translation failed ({}); sending messages as they are for 15 seconds".format(e), "red")
        return None
    with cache_lock:
        if len(cache) > 1000:
            cache.clear()
        cache[key] = result
    return result


def same_language(source: str, target: str) -> bool:
    return source.split("-")[0].lower() == target.split("-")[0].lower()


def worth_translating(text: str) -> bool:
    return not text.startswith(":") and sum(ch.isalpha() for ch in text) >= 2


# What we sent recently, so the server's copy of our own message isn't
# translated back when it comes in.
sent = {}  # normalised text -> time
sent_lock = threading.Lock()


def norm(text: str) -> str:
    return " ".join(text.lower().split())


def remember_sent(text: str) -> None:
    now = time.monotonic()
    with sent_lock:
        for old in [t for t, at in sent.items() if now - at > 30]:
            del sent[old]
        sent[norm(text)] = now


def we_sent(text: str) -> bool:
    with sent_lock:
        return norm(text) in sent


# Blocked packets wait here for their translation, one queue per direction
# so messages keep their order. Other packets are never held up.
jobs = {Direction.TO_CLIENT: queue.Queue(), Direction.TO_SERVER: queue.Queue()}


def worker(direction) -> None:
    while True:
        job = jobs[direction].get()
        try:
            job()
        except Exception as e:
            ext.write_to_console("error: {}".format(e), "red")


def hold(message: HMessage, finish) -> None:
    """Block the packet now; finish(copy) translates and sends the copy later."""
    message.is_blocked = True
    copy = HPacket.from_bytes(bytes(message.packet.bytearray))
    copy.incomplete_identifier = None  # from_bytes leaves it unset, and sending needs it
    jobs[message.direction].put(lambda: finish(copy))


# --- other people's chat ----------------------------------------------------
# Chat, Shout and Whisper to the client: int user, string text, int gesture,
# int bubble, int link count, ...

def on_incoming(message: HMessage) -> None:
    if not state["incoming"]:
        return
    packet = message.packet
    try:
        text = packet.read_string(10, encoding="utf-8")
        links = packet.read_int(10 + 2 + len(text.encode("utf-8")) + 8)
    except Exception:
        return
    if links != 0 or not worth_translating(text) or we_sent(text):
        return  # links point into the text, so leave those messages alone

    def finish(copy: HPacket) -> None:
        result = translate(text, "en")
        if result:
            translation, source = result
            if same_language(source, "en") and any("一" <= ch <= "鿿" for ch in text):
                source = "zh-TW"  # Google reports Traditional Chinese as English
            if not same_language(source, "en") and norm(translation) != norm(text):
                tag = "[{}] ".format(language_name(source)) if state["show_tag"] else ""
                copy.replace_string(10, tag + translation)
        ext.send_to_client(copy)

    hold(message, finish)


# --- what you say -----------------------------------------------------------
# Chat and Shout to the server start with the text; Whisper's text is
# "<name> <message>".

def handle_command(text: str) -> None:
    words = text.split()[1:]
    if len(words) == 2 and words[0] == "in" and words[1] in ("on", "off"):
        set_setting("incoming", words[1] == "on")
    elif len(words) >= 2 and words[0] == "out":
        wanted = " ".join(words[1:])
        if wanted == "off":
            set_setting("outgoing", False)
        else:
            code = next((c for n, c in LANGUAGES.items() if n.lower() == wanted or c.lower() == wanted), None)
            if code is None and 2 <= len(wanted) <= 5 and wanted.replace("-", "").isalpha():
                code = wanted  # some other Google Translate code
            if code is None:
                ext.write_to_console("unknown language '{}'".format(wanted), "red")
                return
            with state_lock:
                state["language"], state["outgoing"] = code, True
                save_settings()
    else:
        ext.write_to_console("usage: :translate in on|off, :translate out <language>|off")
        return
    ext.write_to_console(describe())


def describe() -> str:
    lang = state["language"]
    return "chat into English: {}; what I say: {}".format(
        "on" if state["incoming"] else "off",
        "into " + language_name(lang) if state["outgoing"] else "off")


def on_outgoing(message: HMessage, whisper: bool = False) -> None:
    packet = message.packet
    try:
        text = packet.read_string(6, encoding="utf-8")
    except Exception:
        return
    if text.lower().split(" ")[0] == ":translate":
        handle_command(text.lower())
        message.is_blocked = True  # keep the command out of the room
        return
    if not state["outgoing"]:
        return
    prefix, said = "", text
    if whisper:
        name, space, said = text.partition(" ")
        if not space:
            return
        prefix = name + " "
    if not worth_translating(said):
        return
    target = state["language"]

    def finish(copy: HPacket) -> None:
        result = translate(said, target)
        if result and not same_language(result[1], target):
            translation = result[0][:MAX_CHAT]
            remember_sent(translation)
            copy.replace_string(6, prefix + translation)
        ext.send_to_server(copy)

    hold(message, finish)


def on_connection_start() -> None:
    names = ext.packet_infos if ext.packet_infos else {Direction.TO_CLIENT: {}, Direction.TO_SERVER: {}}
    missing = [d + " " + n for d, key in (("incoming", Direction.TO_CLIENT), ("outgoing", Direction.TO_SERVER))
               for n in ("Chat", "Shout", "Whisper") if n not in names[key]]
    if missing:
        ext.write_to_console("hscope has no name yet for: {}; those messages will not be translated".format(", ".join(missing)))


# --- the window -------------------------------------------------------------

BLUE, BLUE_DARK, PANEL, INK, SOFT = "#1e7295", "#0f465e", "#eceae0", "#1b1b1b", "#6a6860"
GREEN, GREEN_DARK, RED, RED_DARK = "#4bb53f", "#2a6e22", "#d0332c", "#821b16"


class TranslatorWindow:
    def __init__(self, root: tk.Tk):
        self.root = root
        root.title("Translator")
        root.configure(bg=PANEL)
        root.resizable(False, False)
        root.protocol("WM_DELETE_WINDOW", root.withdraw)  # closing just hides it

        title = tk.Frame(root, bg=BLUE, highlightbackground=BLUE_DARK, highlightthickness=1)
        title.pack(fill="x", padx=8, pady=(8, 4))
        tk.Label(title, text="Translator", bg=BLUE, fg="white", font=("Verdana", 11, "bold"), anchor="w").pack(fill="x", padx=8, pady=4)

        body = tk.Frame(root, bg=PANEL)
        body.pack(fill="both", padx=12, pady=4)

        # Other people's chat.
        tk.Label(body, text="Other people's chat", bg=PANEL, fg=INK, font=("Verdana", 9, "bold")).grid(row=0, column=0, sticky="w", pady=(4, 2))
        self.incoming = self.switch(body, lambda: self.flip("incoming"))
        self.incoming.grid(row=1, column=0, sticky="w")
        self.show_tag = tk.BooleanVar(value=state["show_tag"])
        tk.Checkbutton(body, text="Show the language, e.g. [Spanish]", variable=self.show_tag, bg=PANEL, fg=INK,
                       activebackground=PANEL, font=("Verdana", 9),
                       command=lambda: set_setting("show_tag", self.show_tag.get())).grid(row=2, column=0, sticky="w", pady=(4, 0))

        # What I say.
        tk.Label(body, text="What I say", bg=PANEL, fg=INK, font=("Verdana", 9, "bold")).grid(row=3, column=0, sticky="w", pady=(14, 2))
        self.outgoing = self.switch(body, lambda: self.flip("outgoing"))
        self.outgoing.grid(row=4, column=0, sticky="w")
        row = tk.Frame(body, bg=PANEL)
        row.grid(row=5, column=0, sticky="w", pady=(6, 0))
        tk.Label(row, text="Translate into", bg=PANEL, fg=INK, font=("Verdana", 9)).pack(side="left")
        self.language = tk.StringVar()
        self.picker = ttk.Combobox(row, textvariable=self.language, values=list(LANGUAGES), state="readonly",
                                   width=22, height=15, font=("Verdana", 9))
        self.picker.pack(side="left", padx=6)
        self.picker.bind("<<ComboboxSelected>>", lambda _: (self.language_picked(), setattr(self, "typed", "")))
        self.picker.bind("<Key>", self.jump_closed)
        # Keys typed while the list is open go to its listbox, so listen there too.
        self.typed, self.typed_at = "", 0.0
        self.listbox = self.picker.tk.call("ttk::combobox::PopdownWindow", str(self.picker)) + ".f.l"
        on_key = self.root.register(self.jump_open)
        self.picker.tk.call("bind", self.listbox, "<Key>", 'if {"[%s %%A]" == "break"} break' % on_key)

        tk.Label(body, text="Chat text is sent to Google Translate.", bg=PANEL, fg=SOFT,
                 font=("Verdana", 8)).grid(row=6, column=0, sticky="w", pady=(14, 0))
        tk.Label(body, text="In chat: :translate in on|off, :translate out spanish|off", bg=PANEL, fg=SOFT,
                 font=("Verdana", 8)).grid(row=7, column=0, sticky="w", pady=(2, 8))

        self.shown = None
        self.refresh()

    def switch(self, parent, command) -> tk.Button:
        return tk.Button(parent, font=("Verdana", 10, "bold"), fg="white", relief="flat", bd=0, width=26, pady=4,
                         cursor="hand2", command=command)

    def flip(self, key):
        set_setting(key, not state[key])
        self.refresh()

    def language_picked(self):
        with state_lock:
            state["language"], state["outgoing"] = LANGUAGES[self.language.get()], True
            save_settings()
        self.refresh()

    def find(self, char: str, current: int):
        """Type-ahead like Windows lists: letters typed quickly spell the start
        of a name ("mal" finds Malagasy); one letter again and again steps
        through the names starting with it. Returns an index, or None."""
        now = time.monotonic()
        self.typed = (self.typed if now - self.typed_at < 1.0 else "") + char.lower()
        self.typed_at = now
        names = [n.lower() for n in LANGUAGES]
        if len(set(self.typed)) == 1:  # the same letter: step to the next one
            prefix, start = self.typed[0], current + 1
        else:
            prefix, start = self.typed, current
        order = list(range(start, len(names))) + list(range(0, start))
        return next((i for i in order if names[i].startswith(prefix)), None)

    def jump_closed(self, event):
        """A letter typed on the closed list picks the language."""
        if len(event.char) != 1 or not event.char.isalpha():
            return None
        names = list(LANGUAGES)
        current = self.language.get()
        found = self.find(event.char, names.index(current) if current in names else -1)
        if found is not None:
            self.language.set(names[found])
            self.language_picked()
        return "break"

    def jump_open(self, char: str):
        """A letter typed on the open list moves the highlight there; Enter or
        a click picks it."""
        if len(char) != 1 or not char.isalpha():
            return ""
        lb, call = self.listbox, self.picker.tk.call
        selected = call(lb, "curselection")
        found = self.find(char, int(selected[0]) if selected else -1)
        if found is not None:
            call(lb, "selection", "clear", 0, "end")
            call(lb, "selection", "set", found)
            call(lb, "activate", found)
            call(lb, "see", found)
        return "break"

    def refresh(self):
        for button, key, label in ((self.incoming, "incoming", "Into English"), (self.outgoing, "outgoing", "Translate")):
            on = state[key]
            button.configure(text="{}: {}".format(label, "ON" if on else "OFF"),
                             bg=GREEN if on else RED, activebackground=GREEN_DARK if on else RED_DARK)
        lang = state["language"]
        self.language.set(language_name(lang))
        self.show_tag.set(state["show_tag"])
        self.shown = dict(state)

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
        if self.shown != state:  # settings may have changed from chat
            self.refresh()
        self.root.after(150, self.poll)


# --- start ------------------------------------------------------------------

load_settings()
ui_requests = queue.Queue()  # "show", from the packet threads to the window
for direction in jobs:
    threading.Thread(target=worker, args=(direction,), daemon=True).start()

for name in ("Chat", "Shout", "Whisper"):
    ext.intercept(Direction.TO_CLIENT, on_incoming, name)
ext.intercept(Direction.TO_SERVER, on_outgoing, "Chat")
ext.intercept(Direction.TO_SERVER, on_outgoing, "Shout")
ext.intercept(Direction.TO_SERVER, lambda m: on_outgoing(m, whisper=True), "Whisper")
ext.on_event("connection_start", on_connection_start)
ext.on_event("double_click", lambda: ui_requests.put("show"))  # hscope's "Open" button

try:  # crisp text on high-DPI screens
    import ctypes
    ctypes.windll.shcore.SetProcessDpiAwareness(1)
except Exception:
    pass

root = tk.Tk()
root.withdraw()  # hidden until "Open" is clicked
window = TranslatorWindow(root)
if "--show" in sys.argv:
    root.after(0, window.show)

ext.start()
ext.write_to_console("ready. " + describe() + ". Click Open to change this.")
window.poll()  # only once connected: it closes the window when hscope disconnects us
root.mainloop()
