// Package hearthbot writes bots for Hearth.
//
//	func main() {
//		bot := hearthbot.New()
//		type Hello struct {
//			Who *hearthbot.Person `about:"Whom to greet"`
//		}
//		hearthbot.Command(bot, "hello", "Say hello", func(m *hearthbot.Message, o Hello) error {
//			who := m.Author
//			if o.Who != nil {
//				who = *o.Who
//			}
//			_, err := m.Reply("Hello " + who.Name + "!")
//			return err
//		})
//		log.Fatal(bot.Run())
//	}
//
// hearth-bot starts the program and speaks for it. Each event has its own
// goroutine, and what a handler returns goes to the log. The standard output is
// taken: use the log package, which writes to the standard error.
package hearthbot

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log"
	"os"
	"reflect"
	"strings"
	"sync"
	"time"
)

// hearth-bot stops a program that takes 5 s to end.
const toEnd = 3 * time.Second

// Failed says why something that the bot asked could not be done.
type Failed struct {
	What string
	Why  string
}

func (f *Failed) Error() string { return f.What + ": " + f.Why }

type command struct {
	made object
	run  func(*Message, map[string]json.RawMessage) error
}

type answer struct {
	message string
	err     error
}

// Bot is what it answers to. Say all of it before [Bot.Run].
type Bot struct {
	commands []*command
	acts     map[string]func(*Press) error
	ready    []func() error
	messages []func(*Message) error
	changes  []func(*Message) error
	deletes  []func(Sent) error
	joins    []func(*Group, Member) error
	leaves   []func(*Group, Member) error
	members  []func(*Group, Member) error
	groupsOn []func(*Group) error
	lefts    []func(*Group) error

	running sync.WaitGroup
	mu      sync.Mutex
	me      Person
	groups  map[string]*Group
	tag     int
	waits   map[int]chan answer
	saves   map[string][]chan error
	stopped bool
	write   func(line []byte) error
}

// New bot, which answers to nothing yet.
func New() *Bot {
	return &Bot{
		acts:   map[string]func(*Press) error{},
		groups: map[string]*Group{},
		waits:  map[int]chan answer{},
		saves:  map[string][]chan error{},
	}
}

// Me is the bot, once it is ready.
func (b *Bot) Me() Person {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.me
}

// Groups that the bot is in, in no order.
func (b *Bot) Groups() []*Group {
	b.mu.Lock()
	defer b.mu.Unlock()
	all := make([]*Group, 0, len(b.groups))
	for _, g := range b.groups {
		all = append(all, g)
	}
	return all
}

// ---------------------------------------------------- what it answers to

// Command answers /name. The fields of O are its options, in order: a string,
// an int or a [Person], or a pointer to one if the command does without it. The
// tag `about:"…"` says what an option is, and `choices:"red,blue"` what it can
// be. When one is missing or wrong, the bot answers how to write the command.
//
// It panics if O has a field of another type.
func Command[O any](b *Bot, name, about string, run func(*Message, O) error) {
	made := object{"name": name}
	if about != "" {
		made["about"] = about
	}
	all, err := optionsOf(reflect.TypeFor[O]())
	if err != nil {
		panic(fmt.Sprintf("hearthbot: /%s: %v", name, err))
	}
	if len(all) != 0 {
		made["options"] = all
	}
	c := &command{made: made}
	c.run = func(m *Message, given map[string]json.RawMessage) error {
		var o O
		fields := reflect.ValueOf(&o).Elem()
		for i := range fields.NumField() {
			value, ok := given[nameOf(fields.Type().Field(i))]
			if !ok {
				continue
			}
			if err := json.Unmarshal(value, fields.Field(i).Addr().Interface()); err != nil {
				return err
			}
		}
		return run(m, o)
	}
	b.commands = append(b.commands, c)
}

func nameOf(f reflect.StructField) string { return strings.ToLower(f.Name) }

func optionsOf(t reflect.Type) ([]object, error) {
	if t.Kind() != reflect.Struct {
		return nil, fmt.Errorf("options are the fields of a struct, not %v", t)
	}
	var all []object
	for i := range t.NumField() {
		f := t.Field(i)
		of, optional := f.Type, f.Type.Kind() == reflect.Pointer
		if optional {
			of = of.Elem()
		}
		one := object{"name": nameOf(f)}
		choices, chosen := f.Tag.Lookup("choices")
		switch {
		case !f.IsExported():
			return nil, fmt.Errorf("the option %s has a small letter", f.Name)
		case of == reflect.TypeFor[Person]():
			one["kind"] = "person"
		case of.Kind() == reflect.Int:
			one["kind"] = "number"
		case of.Kind() == reflect.String && chosen:
			one["kind"], one["choices"] = "choice", strings.Split(choices, ",")
		case of.Kind() == reflect.String:
			one["kind"] = "text"
		default:
			return nil, fmt.Errorf("the option %s is a string, an int or a Person, not %v", f.Name, of)
		}
		if about := f.Tag.Get("about"); about != "" {
			one["about"] = about
		}
		if optional {
			one["required"] = false
		}
		all = append(all, one)
	}
	return all, nil
}

// Button of this name, whatever follows a ":" in it.
func (b *Bot) Button(name string, run func(*Press) error) { b.acts["button "+name] = run }

// Menu of this name.
func (b *Bot) Menu(name string, run func(*Press) error) { b.acts["menu "+name] = run }

// Form of this name.
func (b *Bot) Form(name string, run func(*Press) error) { b.acts["form "+name] = run }

// OnReady runs each time the bot starts.
func (b *Bot) OnReady(run func() error) { b.ready = append(b.ready, run) }

// OnMessage hears of any message but a command of the bot.
func (b *Bot) OnMessage(run func(*Message) error) { b.messages = append(b.messages, run) }

// OnChange hears of a message whose text or reactions changed. The bot's own
// too.
func (b *Bot) OnChange(run func(*Message) error) { b.changes = append(b.changes, run) }

// OnDelete hears of a message that is gone.
func (b *Bot) OnDelete(run func(Sent) error) { b.deletes = append(b.deletes, run) }

// OnJoin hears of someone new in a group.
func (b *Bot) OnJoin(run func(*Group, Member) error) { b.joins = append(b.joins, run) }

// OnLeave hears of someone who is no longer in a group.
func (b *Bot) OnLeave(run func(*Group, Member) error) { b.leaves = append(b.leaves, run) }

// OnMember hears of someone whose name or roles changed.
func (b *Bot) OnMember(run func(*Group, Member) error) { b.members = append(b.members, run) }

// OnGroup hears of a new group, or of one that changed.
func (b *Bot) OnGroup(run func(*Group) error) { b.groupsOn = append(b.groupsOn, run) }

// OnLeft hears of a group that the bot is no longer in.
func (b *Bot) OnLeft(run func(*Group) error) { b.lefts = append(b.lefts, run) }

// ---------------------------------------------------------- what it asks

// Person is the conversation with someone who has the bot as a contact.
func (b *Bot) Person(who Person) Place { return Place{b, "person:" + who.ID} }

// ask for something, and wait until it is done.
func (b *Bot) ask(what any) (string, error) {
	line, err := json.Marshal(what)
	if err != nil {
		return "", err
	}
	var kind struct{ Do string }
	if err := json.Unmarshal(line, &kind); err != nil {
		return "", err
	}
	wait := make(chan answer, 1)
	b.mu.Lock()
	if b.write == nil {
		b.mu.Unlock()
		return "", &Failed{kind.Do, "the bot does not run yet"}
	}
	b.tag++
	tag := b.tag
	if b.stopped {
		// it is still read, but nothing answers
		wait <- answer{err: &Failed{Why: "hearth-bot stopped"}}
	} else {
		b.waits[tag] = wait
	}
	line = fmt.Appendf(line[:len(line)-1], `,"tag":%d}`, tag)
	err = b.write(line)
	b.mu.Unlock()
	if err != nil {
		return "", err
	}
	got := <-wait
	var failed *Failed
	if errors.As(got.err, &failed) {
		failed.What = kind.Do
	}
	return got.message, got.err
}

func (b *Bot) done(what any) error {
	_, err := b.ask(what)
	return err
}

func (b *Bot) sent(what any) (*Sent, error) {
	message, err := b.ask(what)
	if err != nil {
		return nil, err
	}
	return &Sent{b, message}, nil
}

func (b *Bot) save(message, path string) error {
	saved := make(chan error, 1)
	b.mu.Lock()
	b.saves[message] = append(b.saves[message], saved)
	b.mu.Unlock()
	if err := b.done(object{"do": "save_file", "message": message, "path": path}); err != nil {
		return err
	}
	return <-saved
}

// -------------------------------------------------------- what it is told

type toldGroup struct {
	In       string `json:"in"`
	Name     string `json:"name"`
	Channels []struct {
		In   string `json:"in"`
		Name string `json:"name"`
	} `json:"channels"`
	Members   []Member `json:"members"`
	Roles     []string `json:"roles"`
	Gives     []string `json:"gives"`
	Moderates bool     `json:"moderates"`
	ReadsAll  bool     `json:"reads_all"`
}

type told struct {
	Event   string          `json:"event"`
	Tag     int             `json:"tag"`
	Why     string          `json:"why"`
	Bot     Person          `json:"bot"`
	Groups  []toldGroup     `json:"groups"`
	Message string          `json:"message"`
	Act     string          `json:"act"`
	In      string          `json:"in"`
	Group   *string         `json:"group"`
	From    Person          `json:"from"`
	Who     Person          `json:"who"`
	Member  Member          `json:"member"`
	Name    string          `json:"name"`
	Values  []string        `json:"values"`
	Answers json.RawMessage `json:"answers"`
	Text    string          `json:"text"`
	Command *struct {
		Name    string                     `json:"name"`
		Args    string                     `json:"args"`
		Options map[string]json.RawMessage `json:"options"`
		Wrong   *string                    `json:"wrong"`
	} `json:"command"`
	Mine      bool       `json:"mine"`
	Mentioned bool       `json:"mentioned"`
	ReplyTo   *string    `json:"reply_to"`
	File      *File      `json:"file"`
	Reactions []Reaction `json:"reactions"`
	Time      int64      `json:"time"`
}

func (b *Bot) setGroup(t toldGroup) *Group {
	g := &Group{
		Place: Place{b, t.In}, Name: t.Name, Roles: t.Roles, Gives: t.Gives,
		Moderates: t.Moderates, ReadsAll: t.ReadsAll, members: map[string]Member{},
	}
	for _, c := range t.Channels {
		g.Channels = append(g.Channels, Channel{Place{b, c.In}, c.Name})
	}
	for _, m := range t.Members {
		g.members[m.ID] = m
	}
	b.mu.Lock()
	b.groups[g.Address] = g
	b.mu.Unlock()
	return g
}

func (b *Bot) group(address string) *Group {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.groups[groupOf(address)]
}

func (b *Bot) message(e *told) *Message {
	m := &Message{
		Sent: Sent{b, e.Message}, Place: Place{b, e.In}, Author: e.From, Text: e.Text,
		Group: b.group(e.In), Mine: e.Mine, Mentioned: e.Mentioned, File: e.File,
		Reactions: e.Reactions, Time: time.UnixMilli(e.Time),
	}
	if e.ReplyTo != nil {
		m.ReplyTo = &Sent{b, *e.ReplyTo}
	}
	if e.Command != nil {
		m.Args = e.Command.Args
	}
	return m
}

// tell the bot one line of hearth-bot.
func (b *Bot) tell(line []byte) error {
	var e told
	if err := json.Unmarshal(line, &e); err != nil {
		return err
	}
	switch e.Event {
	case "done":
		b.answered(&e, nil)
	case "failed":
		b.answered(&e, &Failed{Why: e.Why})
	case "ready":
		b.mu.Lock()
		b.me = e.Bot
		clear(b.groups)
		b.mu.Unlock()
		for _, g := range e.Groups {
			b.setGroup(g)
		}
		if len(b.commands) != 0 {
			all := make([]object, len(b.commands))
			for i, c := range b.commands {
				all[i] = c.made
			}
			b.start(func() error { return b.done(object{"do": "commands", "commands": all}) })
		}
		for _, run := range b.ready {
			b.start(run)
		}
	case "message":
		b.heardMessage(&e)
	case "changed":
		hear(b, b.changes, b.message(&e))
	case "deleted":
		hear(b, b.deletes, Sent{b, e.Message})
	case "act":
		b.heardAct(&e)
	case "saved":
		b.mu.Lock()
		for _, saved := range b.saves[e.Message] {
			saved <- nil
		}
		delete(b.saves, e.Message)
		b.mu.Unlock()
	case "group":
		var g toldGroup
		if err := json.Unmarshal(line, &g); err != nil {
			return err
		}
		hear(b, b.groupsOn, b.setGroup(g))
	case "left":
		if g := b.group(*e.Group); g != nil {
			b.mu.Lock()
			delete(b.groups, g.Address)
			b.mu.Unlock()
			hear(b, b.lefts, g)
		}
	case "joined", "member", "gone":
		b.heardMember(&e)
	}
	// others can come
	return nil
}

func (b *Bot) heardMember(e *told) {
	g := b.group(*e.Group)
	if g == nil {
		return
	}
	who, all := e.Member, b.members
	g.mu.Lock()
	switch e.Event {
	case "gone":
		all, who = b.leaves, Member{Person: e.Who}
		if known, ok := g.members[who.ID]; ok {
			who = known
		}
		delete(g.members, who.ID)
	case "joined":
		all = b.joins
		fallthrough
	default:
		g.members[who.ID] = who
	}
	g.mu.Unlock()
	for _, run := range all {
		b.start(func() error { return run(g, who) })
	}
}

func (b *Bot) heardMessage(e *told) {
	m := b.message(e)
	if e.Command == nil {
		hear(b, b.messages, m)
		return
	}
	for _, c := range b.commands {
		if !strings.EqualFold(c.made["name"].(string), e.Command.Name) {
			continue
		}
		b.start(func() error {
			if e.Command.Wrong != nil {
				_, err := m.Reply(*e.Command.Wrong)
				return err
			}
			return c.run(m, e.Command.Options)
		})
		return
	}
	hear(b, b.messages, m)
}

func (b *Bot) heardAct(e *told) {
	kind := "button "
	p := &Press{
		bot: b, Address: e.Act, Message: Sent{b, e.Message}, Place: Place{b, e.In},
		Group: b.group(e.In), Author: e.From, Values: e.Values,
	}
	if e.Values != nil {
		kind = "menu "
	}
	if e.Answers != nil {
		kind = "form "
		if err := json.Unmarshal(e.Answers, &p.Answers); err != nil {
			log.Print(err)
			return
		}
	}
	p.Name, p.Data, _ = strings.Cut(e.Name, ":")
	run, ok := b.acts[kind+e.Name]
	if !ok {
		run, ok = b.acts[kind+p.Name]
	}
	if !ok {
		log.Printf("no %sis called %s", kind, p.Name)
		return
	}
	b.start(func() error { return run(p) })
}

func (b *Bot) answered(e *told, failed *Failed) {
	b.mu.Lock()
	wait, ok := b.waits[e.Tag]
	delete(b.waits, e.Tag)
	b.mu.Unlock()
	switch {
	case !ok:
		log.Print("hearth-bot: ", e.Why)
	case failed != nil:
		wait <- answer{err: failed}
	default:
		wait <- answer{message: e.Message}
	}
}

// --------------------------------------------------------------- running

func hear[T any](b *Bot, all []func(T) error, what T) {
	for _, run := range all {
		b.start(func() error { return run(what) })
	}
}

func (b *Bot) start(run func() error) {
	b.running.Add(1)
	go func() {
		defer b.running.Done()
		// one handler does not take the others with it
		defer func() {
			if why := recover(); why != nil {
				log.Printf("a handler panicked: %v", why)
			}
		}()
		if err := run(); err != nil {
			log.Print(err)
		}
	}()
}

// Run talks with hearth-bot until it stops.
func (b *Bot) Run() error { return b.serve(os.Stdin, os.Stdout) }

func (b *Bot) serve(in io.Reader, out io.Writer) error {
	b.mu.Lock()
	b.stopped = false
	b.write = func(line []byte) error {
		_, err := out.Write(append(line, '\n'))
		return err
	}
	b.mu.Unlock()
	lines := bufio.NewReader(in)
	var err error
	for {
		var line []byte
		line, err = lines.ReadBytes('\n')
		if len(line) == 0 || err != nil {
			break
		}
		if wrong := b.tell(line); wrong != nil {
			log.Print("not understood: ", wrong)
		}
	}
	// nothing answers any more
	b.mu.Lock()
	b.stopped = true
	for tag, wait := range b.waits {
		wait <- answer{err: &Failed{Why: "hearth-bot stopped"}}
		delete(b.waits, tag)
	}
	for _, all := range b.saves {
		for _, saved := range all {
			saved <- &Failed{"save_file", "hearth-bot stopped"}
		}
	}
	clear(b.saves)
	b.mu.Unlock()
	ended := make(chan struct{})
	go func() {
		b.running.Wait()
		close(ended)
	}()
	select {
	case <-ended:
	case <-time.After(toEnd):
	}
	if errors.Is(err, io.EOF) {
		return nil
	}
	return err
}
