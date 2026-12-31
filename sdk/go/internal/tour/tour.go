// Package tour has the bot that every kit writes: it answers
// sdk/protocol/told.jsonl with sdk/protocol/asked.jsonl.
package tour

import (
	"errors"
	"fmt"
	"strings"

	bots "github.com/mgl/hearth/sdk/go"
)

type roll struct {
	Dice  string       `about:"Like 2d6"`
	Times *int         `about:"How many times"`
	Who   *bots.Person `about:"For whom"`
}

type paint struct {
	Color string `choices:"red,blue"`
}

// Bot of the tour.
func Bot() *bots.Bot {
	bot := bots.New()
	bots.Command(bot, "roll", "Roll dice", rolls)
	bots.Command(bot, "paint", "Choose a color", func(m *bots.Message, o paint) error {
		_, err := m.Reply(o.Color)
		return err
	})
	bot.OnMessage(func(m *bots.Message) error {
		switch {
		case m.Mentioned && m.File != nil && m.ReplyTo != nil:
			if err := m.SaveFile(m.File.Name); err != nil {
				return err
			}
			return m.Delete()
		case m.Group == nil:
			_, err := m.Send("hello " + m.Author.Name)
			_, file := m.Place.SendFile("rules.txt", "The rules")
			return errors.Join(err, file)
		}
		return nil
	})
	bot.Button("again", func(p *bots.Press) error {
		if err := p.Message.Edit(p.Author.Name + " rolls " + p.Data + " again"); err != nil {
			return err
		}
		return p.Aside("Done")
	})
	bot.Button("why", func(p *bots.Press) error {
		return p.Ask(bots.Form{Name: "because", Title: "Why?", Questions: []bots.Question{
			{Name: "reason", Label: "Your reason", Hint: "In a few words", Long: true},
			{Name: "more", Label: "Anything else?", Value: "No", Optional: true},
		}})
	})
	bot.Menu("color", func(p *bots.Press) error {
		if err := p.Group.GiveRole(p.Author, p.Group.Gives[0]); err != nil {
			return err
		}
		return p.Aside(strings.Join(p.Values, ", "))
	})
	bot.Form("because", func(p *bots.Press) error {
		return p.Aside("Because " + p.Answers["reason"])
	})
	bot.OnChange(func(m *bots.Message) error {
		if first := m.Reactions[0]; m.Mine && first.By[0].Name == "Bob" {
			return m.Unreact(first.Emoji)
		}
		return nil
	})
	bot.OnJoin(func(g *bots.Group, who bots.Member) error {
		if _, ok := g.Member(who.ID); !ok {
			return errors.New("not a member")
		}
		_, err := g.Send("Welcome " + who.Name + "!")
		return err
	})
	bot.OnMember(func(g *bots.Group, who bots.Member) error {
		return g.TakeRole(who.Person, who.Roles[0])
	})
	bot.OnLeave(func(g *bots.Group, who bots.Member) error {
		if _, ok := g.Member(who.ID); ok {
			return errors.New("still a member")
		}
		if _, err := g.Channel("dice").Send(who.Name + " left"); err != nil {
			return err
		}
		return g.Ban(who.Person)
	})
	return bot
}

func rolls(m *bots.Message, o roll) error {
	if o.Who == nil {
		if _, err := m.Reply(m.Author.Name + " rolls " + o.Dice); err != nil {
			return err
		}
		return m.React("🎲")
	}
	text := fmt.Sprintf("%s rolls %s %d times for %s", m.Author.Name, o.Dice, *o.Times, o.Who.Name)
	_, err := m.Reply(text,
		bots.Card{Title: "Dice", Color: bots.Blue, Fields: []bots.Field{
			{Name: "Dice", Value: o.Dice, Short: true},
			{Name: "Note", Value: "Good luck"},
		}},
		bots.Row{
			{Label: "Again", Name: "again:" + o.Dice, Look: bots.Primary},
			{Label: "Why?", Name: "why"},
			{Label: "Rules", Link: "https://example.org/rules"},
			{Label: "Stop", Name: "stop", Look: bots.Danger, Off: true},
		},
		bots.Menu{Name: "color", Hint: "Colors", Most: 2, Options: []bots.Choice{
			{Value: "red", Label: "Red", About: "Warm"},
			{Value: "blue"},
		}},
	)
	return err
}
