# Bots for Hearth, in Go

Only the standard library. Go 1.24 or later.

```go
type hello struct{ Word *string }

bot := hearthbot.New()
hearthbot.Command(bot, "hello", "Say hello", func(m *hearthbot.Message, o hello) error {
	word := "Hello"
	if o.Word != nil {
		word = *o.Word
	}
	_, err := m.Reply(word + " " + m.Author.Name + "!")
	return err
})
log.Fatal(bot.Run())
```

`hearth-bot` starts the program and connects it to Hearth: `hearth-bot new my-bot
--lang go` makes a folder that is ready to run, with this kit in it.

- [Create a bot](https://mgl.github.io/Hearth/bots/create/)
- [What a bot can do](https://mgl.github.io/Hearth/bots/features/)
