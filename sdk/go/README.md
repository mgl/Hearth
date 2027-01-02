# Bots for Clos, in Go

Only the standard library. Go 1.26 or later.

```go
type hello struct{ Word *string }

bot := closbot.New()
closbot.Command(bot, "hello", "Say hello", func(m *closbot.Message, o hello) error {
	word := "Hello"
	if o.Word != nil {
		word = *o.Word
	}
	_, err := m.Reply(word + " " + m.Author.Name + "!")
	return err
})
log.Fatal(bot.Run())
```

`clos-bot` starts the program and connects it to Clos: `clos-bot new my-bot
--lang go` makes a folder that is ready to run, with this kit in it.

- [Create a bot](https://mgl.github.io/clos/bots/create/)
- [What a bot can do](https://mgl.github.io/clos/bots/features/)
