"""Has the Discord library of a bot talk to hearth-bot, on this machine."""

import importlib.util
import os
import sys
import threading

LIBRARIES = ("discord", "nextcord", "disnake")
API = os.environ["DISCORD_API"] + "/v10"
GATEWAY = os.environ["DISCORD_GATEWAY"]


class Hook:
    def find_spec(self, name, path=None, target=None):
        library, _, part = name.partition(".")
        if library not in LIBRARIES or part not in ("http", "gateway"):
            return None
        sys.meta_path.remove(self)
        try:
            spec = importlib.util.find_spec(name)
        finally:
            sys.meta_path.insert(0, self)
        if spec is not None:
            load = spec.loader.exec_module

            def exec_module(module):
                load(module)
                if part == "http":
                    module.Route.BASE = API
                    module._set_api_version = lambda version: None
                else:
                    from yarl import URL

                    module.DiscordWebSocket.DEFAULT_GATEWAY = URL(GATEWAY)

            spec.loader.exec_module = exec_module
        return spec


def last():
    """hearth-bot holds our input open for as long as it is there."""
    while os.read(0, 4096):
        pass
    os._exit(0)


sys.meta_path.insert(0, Hook())
threading.Thread(target=last, daemon=True).start()
