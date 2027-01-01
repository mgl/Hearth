"""Rolls dice: /roll, /roll 20, /roll 2d6."""

import json
import random
import re
import sys

for line in sys.stdin:
    event = json.loads(line)
    command = event.get("command")
    if event["event"] != "message" or not command:
        continue
    dice = re.fullmatch(r"(?:(\d{1,2})d)?(\d{1,4})", command["args"] or "6")
    if dice and int(dice[2]) > 0 and dice[1] != "0":
        rolls = [random.randint(1, int(dice[2])) for _ in range(int(dice[1] or 1))]
        text = f"🎲 {sum(rolls)}"
        if len(rolls) > 1:
            text += f" ({' + '.join(map(str, rolls))})"
    else:
        text = "Try /roll, /roll 20 or /roll 2d6."
    print(json.dumps({"do": "reply", "to": event["message"], "text": text}), flush=True)
