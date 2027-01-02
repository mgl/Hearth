// Rolls dice: /roll, /roll 20, /roll 2d6.
package main

import (
	"fmt"
	"log"
	"math/rand/v2"
	"regexp"
	"strconv"

	closbot "github.com/mgl/clos/sdk/go"
)

type roll struct {
	Dice *string `about:"20, or 2d6"`
}

var asked = regexp.MustCompile(`^(?:([1-9]\d?)d)?([1-9]\d{0,3})$`)

func rolled(dice string) (string, closbot.Row) {
	match := asked.FindStringSubmatch(dice)
	if match == nil {
		return "Try /roll, /roll 20 or /roll 2d6.", closbot.Row{{Label: "Roll 6", Name: "again:6"}}
	}
	times, _ := strconv.Atoi(match[1])
	sides, _ := strconv.Atoi(match[2])
	sum := 0
	for range max(times, 1) {
		sum += 1 + rand.IntN(sides)
	}
	return fmt.Sprintf("🎲 %s: %d", dice, sum), closbot.Row{{Label: "Again", Name: "again:" + dice}}
}

func newBot() *closbot.Bot {
	bot := closbot.New()
	closbot.Command(bot, "roll", "Roll dice", func(m *closbot.Message, o roll) error {
		dice := "6"
		if o.Dice != nil {
			dice = *o.Dice
		}
		text, again := rolled(dice)
		_, err := m.Reply(text, again)
		return err
	})
	bot.Button("again", func(p *closbot.Press) error {
		text, again := rolled(p.Data)
		if err := p.Message.Edit(text, again); err != nil {
			return err
		}
		return p.Aside("Rolled again")
	})
	return bot
}

func main() {
	if err := newBot().Run(); err != nil {
		log.Fatal(err)
	}
}
