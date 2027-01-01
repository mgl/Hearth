In Go:

- Go 1.24 or later, and only the standard library. Run `gofmt` and `go vet`.
- Each event has its own goroutine: guard what they share with a `sync.Mutex`.
  Start what runs on its own with `go` in `bot.OnReady`.
- An optional option is a pointer, nil when it is not given.
- `Trial`: `trial.Command("roll", map[string]any{"dice": "2d6"})`,
  `trial.Press("again:2d6")`, `trial.Choose("color", "red")`,
  `trial.Fill("because", map[string]string{"reason": "fun"})`, `trial.Says("hi")`,
  `trial.Joins(hearthbot.Person{ID: "eve", Name: "Eve"})`. Set `trial.Author = trial.Bob`
  for what Bob does, and `trial.Refuses = []string{"edit"}`. Each gives a slice of `Did`:
  `Do`, `Text`, `Buttons`, and all of it in `All`.
