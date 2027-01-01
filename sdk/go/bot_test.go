package hearthbot_test

import (
	"bytes"
	"encoding/json"
	"errors"
	"log"
	"os"
	"os/exec"
	"reflect"
	"strings"
	"testing"

	bots "github.com/mgl/hearth/sdk/go"
	"github.com/mgl/hearth/sdk/go/internal/tour"
)

// TestMain is also the program that hearth-bot would run.
func TestMain(m *testing.M) {
	if os.Getenv("HEARTH_TOUR") == "" {
		os.Exit(m.Run())
	}
	log.SetFlags(0)
	if err := tour.Bot().Run(); err != nil {
		log.Fatal(err)
	}
}

func lines(t *testing.T, name string) []map[string]any {
	t.Helper()
	all, err := os.ReadFile("../protocol/" + name)
	if err != nil {
		t.Fatal(err)
	}
	return parsed(t, all)
}

func parsed(t *testing.T, all []byte) (made []map[string]any) {
	t.Helper()
	for line := range bytes.Lines(all) {
		var one map[string]any
		if err := json.Unmarshal(line, &one); err != nil {
			t.Fatalf("%v: %s", err, line)
		}
		made = append(made, one)
	}
	return made
}

func same(t *testing.T, got, want any) {
	t.Helper()
	if !reflect.DeepEqual(got, want) {
		t.Errorf("got  %v\nwant %v", got, want)
	}
}

func dos(all []bots.Did) (made []string) {
	for _, d := range all {
		made = append(made, d.Do)
	}
	return made
}

func TestTheTourAsksWhatEveryKitAsks(t *testing.T) {
	bot := tour.Bot()
	trial := bots.NewTrial(bot)
	var did []map[string]any
	for _, event := range lines(t, "told.jsonl") {
		for _, d := range trial.Tell(event) {
			did = append(did, d.All)
		}
	}
	want := lines(t, "asked.jsonl")
	same(t, len(did), len(want))
	for i := range min(len(did), len(want)) {
		same(t, did[i], want[i])
	}
	same(t, len(bot.Groups()), 0)
	same(t, bot.Me().Name, "Dice")
}

func TestItTalksOverItsStandardInputAndOutput(t *testing.T) {
	told, err := os.ReadFile("../protocol/told.jsonl")
	if err != nil {
		t.Fatal(err)
	}
	all := bytes.SplitAfter(told, []byte("\n"))
	said := [][]byte{all[0], []byte("not json\n{\"event\": \"new one\"}\n"), all[2]}
	program := exec.Command(os.Args[0])
	program.Env = append(os.Environ(), "HEARTH_TOUR=1")
	program.Stdin = bytes.NewReader(bytes.Join(said, nil))
	var logged bytes.Buffer
	program.Stderr = &logged
	out, err := program.Output()
	if err != nil {
		t.Fatal(err, logged.String())
	}
	asked := parsed(t, out)
	if len(asked) != 2 || asked[0]["tag"] == asked[1]["tag"] {
		t.Error(asked)
	}
	for _, says := range []string{"not understood", "reply: hearth-bot stopped"} {
		if !strings.Contains(logged.String(), says) {
			t.Errorf("%q is not in %s", says, &logged)
		}
	}
}

func TestWhatFailsIsReturnedOrLogged(t *testing.T) {
	bot := bots.New()
	var seen error
	bots.Command(bot, "waits", "", func(m *bots.Message, _ struct{}) error {
		_, seen = m.Reply("a")
		return m.React("b")
	})
	bots.Command(bot, "breaks", "", func(*bots.Message, struct{}) error { panic("oops") })
	bots.Command(bot, "fails", "", func(*bots.Message, struct{}) error { return errors.New("no luck") })
	trial := bots.NewTrial(bot)
	trial.Refuses = []string{"reply"}
	same(t, dos(trial.Command("waits", nil)), []string{"reply", "react"})
	var failed *bots.Failed
	if !errors.As(seen, &failed) || seen.Error() != "reply: refused" {
		t.Error(seen)
	}
	var logged bytes.Buffer
	log.SetOutput(&logged)
	defer log.SetOutput(os.Stderr)
	trial.Command("breaks", nil)
	trial.Command("fails", nil)
	for _, says := range []string{"oops", "no luck"} {
		if !strings.Contains(logged.String(), says) {
			t.Errorf("%q is not in %s", says, &logged)
		}
	}
}

func TestATrialPlaysPeople(t *testing.T) {
	bot := bots.New()
	type poll struct {
		About string
		Who   bots.Person
	}
	bots.Command(bot, "poll", "", func(m *bots.Message, o poll) error {
		sent, err := m.Send(o.About+" "+o.Who.Name+"?", bots.Row{{Label: "Yes", Name: "yes"}})
		if err != nil {
			return err
		}
		return sent.Edit("changed")
	})
	bot.Button("yes", func(p *bots.Press) error { return p.Aside(p.Author.Name + p.Data) })
	bot.Button("where", func(p *bots.Press) error { return p.Aside(p.Message.Address) })
	bot.OnJoin(func(_ *bots.Group, who bots.Member) error {
		_, err := bot.Person(who.Person).Send("hi")
		return err
	})
	trial := bots.NewTrial(bot)
	same(t, dos(trial.Started), []string{"commands"})
	did := trial.Command("poll", map[string]any{"about": "Pizza", "who": trial.Bob})
	same(t, []string{did[0].Text, did[0].Buttons[0], did[1].Text}, []string{"Pizza Bob?", "yes", "changed"})
	trial.Author = trial.Bob
	same(t, trial.Press("yes:1")[0].Text, "Bob1")
	first := trial.On
	trial.Private = true
	trial.Command("poll", map[string]any{"about": "Pasta", "who": trial.Ann})
	for _, on := range []string{trial.On, first} {
		trial.On = on
		same(t, trial.Press("where")[0].Text, on)
	}
	trial.Private = false
	eve := bots.Person{ID: "eve", Name: "Eve"}
	same(t, trial.Joins(eve)[0].All["in"], any("person:eve"))
	same(t, len(bot.Groups()[0].Members()), 4)
	same(t, len(trial.Leaves(eve))+len(trial.Says("hello")), 0)
}

func TestAnOptionHasATypeThatCanBeAsked(t *testing.T) {
	defer func() {
		if why, _ := recover().(string); !strings.Contains(why, "Much") {
			t.Error(why)
		}
	}()
	type pay struct{ Much float64 }
	bots.Command(bots.New(), "pay", "", func(*bots.Message, pay) error { return nil })
}
