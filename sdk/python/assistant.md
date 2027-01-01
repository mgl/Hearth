In Python:

- Python 3.10 or later, and only the standard library: there is nothing to install.
- Handlers are `async`. Do not block in them: use `asyncio.sleep`, and
  `asyncio.to_thread` for what takes time.
- `asyncio.create_task` in `@bot.on_ready` starts what runs on its own. Keep a
  reference to the task.
- `Trial` is called without `await`: `trial.command("roll", trial.bob, dice="2d6")`,
  `trial.press("again:2d6", trial.bob)`, `trial.choose("color", "red")`,
  `trial.fill("because", reason="fun")`, `trial.says("hi")`, `trial.joins(Person("eve", "Eve"))`,
  `Trial(bot, refuses=["edit"])`. Each gives a list of `Did`: `did.do`, `did.text`,
  `did.buttons`, and all of it in `did.what`.
