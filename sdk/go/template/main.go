// Rolls dice: /roll, /roll 20, /roll 2d6.
package main

import (
	"fmt"
	"log"
	"math/rand/v2"
	"regexp"
	"strconv"

	hearthbot "github.com/mgl/hearth/sdk/go"
)

type roll struct {
	Dice *string `about:"20, or 2d6"`
}

var asked = regexp.MustCompile(`^(?:([1-9]\d?)d)?([1-9]\d{0,3})$`)

func rolled(dice string) (string, hearthbot.Row) {
	match := asked.FindStringSubmatch(dice)
	if match == nil {
		return "Try /roll, /roll 20 or /roll 2d6.", hearthbot.Row{{Label: "Roll 6", Name: "again:6"}}
	}
	times, _ := strconv.Atoi(match[1])
	sides, _ := strconv.Atoi(match[2])
	sum := 0
	for range max(times, 1) {
		sum += 1 + rand.IntN(sides)
	}
	return fmt.Sprintf("🎲 %s: %d", dice, sum), hearthbot.Row{{Label: "Again", Name: "again:" + dice}}
}

func newBot() *hearthbot.Bot {
	bot := hearthbot.New()
	hearthbot.Command(bot, "roll", "Roll dice", func(m *hearthbot.Message, o roll) error {
		dice := "6"
		if o.Dice != nil {
			dice = *o.Dice
		}
		text, again := rolled(dice)
		_, err := m.Reply(text, again)
		return err
	})
	bot.Button("again", func(p *hearthbot.Press) error {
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
