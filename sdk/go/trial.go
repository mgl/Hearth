package hearthbot

import (
	"encoding/json"
	"fmt"
	"slices"
	"strings"
	"sync"
)

const trialGroup = "group:abababababababababababababababab"

// Did is something that a bot asked for in a [Trial].
type Did struct {
	// Do says what: "reply", "aside"…
	Do   string
	Text string
	// Buttons has the names of the buttons of a message.
	Buttons []string
	// All of it, as hearth-bot would get it.
	All map[string]any
}

// Trial tests a bot without Hearth. The bot is in a group called Games, with
// Ann, an administrator, and Bob.
//
// Each method returns what the bot did about it, once its handlers are done.
// Everything it asks for is done, but what Refuses names, such as "edit".
//
//	trial := hearthbot.NewTrial(bot)
//	did := trial.Command("roll", map[string]any{"dice": "2d6"})
//	if !strings.HasPrefix(did[0].Text, "🎲") { t.Error(did) }
type Trial struct {
	Ann, Bob Person
	// Author of what follows: Ann, at first.
	Author Person
	// Private tells that what follows is in a conversation with the bot alone.
	Private bool
	Refuses []string
	// On is the message whose parts are used: the last that the bot sent with
	// some. Keep it to come back to that one.
	On string
	// Started is what the bot did as it started.
	Started []Did

	bot     *Bot
	mu      sync.Mutex
	did     []Did
	ids     int
	answers chan object
}

// NewTrial starts the bot.
func NewTrial(b *Bot) *Trial {
	ann, bob, me := Person{"ann", "Ann"}, Person{"bob", "Bob"}, Person{"bot", "Bot"}
	t := &Trial{Ann: ann, Bob: bob, Author: ann, On: trialGroup + "#1", bot: b, answers: make(chan object, 1024)}
	b.write = t.asked
	member := func(p Person, admin bool) object {
		return object{"id": p.ID, "name": p.Name, "admin": admin}
	}
	group := object{
		"in": trialGroup, "name": "Games",
		"channels": []object{{"in": trialGroup + "/general", "name": "general"}},
		"members":  []object{member(ann, true), member(bob, false), member(me, false)},
		"roles":    []string{"Player"}, "gives": []string{"Player"},
		"moderates": true, "reads_all": true,
	}
	t.Started = t.Tell(object{"event": "ready", "bot": me, "groups": []object{group}})
	return t
}

// Says writes this as t.Author.
func (t *Trial) Says(text string) []Did { return t.says(text, nil) }

// Command gives a command with these options: strings, ints and [Person]s.
func (t *Trial) Command(name string, options map[string]any) []Did {
	return t.says("/"+name, object{"name": name, "args": "", "options": options, "wrong": nil})
}

func (t *Trial) says(text string, command object) []Did {
	conv, in := trialGroup, trialGroup+"/general"
	event := object{"event": "message", "from": t.Author, "text": text}
	if t.Private {
		conv = "person:" + t.Author.ID
		in = conv
	} else {
		event["group"], event["channel"] = "Games", "general"
	}
	event["message"], event["in"] = t.id(conv), in
	if command != nil {
		event["command"] = command
	}
	return t.Tell(event)
}

// Press a button.
func (t *Trial) Press(name string) []Did { return t.act(name, object{}) }

// Choose in a menu.
func (t *Trial) Choose(name string, values ...string) []Did {
	return t.act(name, object{"values": values})
}

// Fill a form.
func (t *Trial) Fill(name string, answers map[string]string) []Did {
	return t.act(name, object{"answers": answers})
}

func (t *Trial) act(name string, event object) []Did {
	event["event"], event["name"], event["from"] = "act", name, t.Author
	event["act"] = t.id(t.On) + "!" + t.Author.ID
	event["message"], event["in"] = t.On, trialGroup+"/general"
	if conv, _, _ := strings.Cut(t.On, "#"); conv != trialGroup {
		event["in"] = conv
	}
	return t.Tell(event)
}

// Joins tells that someone is new in the group.
func (t *Trial) Joins(who Person) []Did {
	return t.Tell(object{"event": "joined", "group": trialGroup, "member": who})
}

// Leaves tells that someone left the group.
func (t *Trial) Leaves(who Person) []Did {
	return t.Tell(object{"event": "gone", "group": trialGroup, "who": who})
}

// Tell the bot anything that hearth-bot can.
func (t *Trial) Tell(event map[string]any) []Did {
	t.did = nil
	t.tell(event)
	ended := make(chan struct{})
	go func() {
		t.bot.running.Wait()
		close(ended)
	}()
	for {
		select {
		case answer := <-t.answers:
			t.tell(answer)
		case <-ended:
			t.mu.Lock()
			defer t.mu.Unlock()
			return t.did
		}
	}
}

func (t *Trial) tell(event object) {
	line, err := json.Marshal(event)
	if err == nil {
		err = t.bot.tell(line)
	}
	if err != nil {
		panic(err)
	}
}

func (t *Trial) id(conv string) string {
	t.mu.Lock()
	defer t.mu.Unlock()
	t.ids++
	return fmt.Sprintf("%s#%d", conv, t.ids)
}

func (t *Trial) asked(line []byte) error {
	var all object
	if err := json.Unmarshal(line, &all); err != nil {
		return err
	}
	tag := all["tag"]
	delete(all, "tag")
	did := Did{Do: all["do"].(string), All: all}
	did.Text, _ = all["text"].(string)
	rows, _ := all["rows"].([]any)
	for _, r := range rows {
		buttons, _ := r.([]any)
		for _, b := range buttons {
			if name, ok := b.(object)["name"].(string); ok {
				did.Buttons = append(did.Buttons, name)
			}
		}
	}
	t.mu.Lock()
	t.did = append(t.did, did)
	t.mu.Unlock()
	if slices.Contains(t.Refuses, did.Do) {
		t.answers <- object{"event": "failed", "tag": tag, "why": "refused"}
		return nil
	}
	answer := object{"event": "done", "tag": tag}
	switch did.Do {
	case "send", "send_file":
		conv, _, _ := strings.Cut(all["in"].(string), "/")
		answer["message"] = t.id(conv)
	case "reply":
		conv, _, _ := strings.Cut(all["to"].(string), "#")
		answer["message"] = t.id(conv)
	}
	if message, ok := answer["message"].(string); ok && len(rows) > 0 {
		t.mu.Lock()
		t.On = message
		t.mu.Unlock()
	}
	t.answers <- answer
	if did.Do == "save_file" {
		t.answers <- object{"event": "saved", "message": all["message"]}
	}
	return nil
}
