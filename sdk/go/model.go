package closbot

import (
	"encoding/json"
	"strings"
	"sync"
	"time"
)

// Color of a card.
type Color string

const (
	Red    Color = "red"
	Orange Color = "orange"
	Yellow Color = "yellow"
	Green  Color = "green"
	Teal   Color = "teal"
	Blue   Color = "blue"
	Purple Color = "purple"
	Pink   Color = "pink"
)

// Look of a button: plain, without one of these.
type Look string

const (
	Primary Look = "primary"
	Danger  Look = "danger"
)

// Part is what a message holds besides its text: a [Card], a [Row] or a
// [Menu].
type Part interface{ put(*content) }

type content struct {
	Card *Card `json:"card,omitempty"`
	Rows []any `json:"rows,omitempty"`
}

func made(parts []Part) (c content) {
	for _, p := range parts {
		p.put(&c)
	}
	return c
}

// Card frames the text of a message.
type Card struct {
	Title  string  `json:"title,omitempty"`
	Color  Color   `json:"color,omitempty"`
	Fields []Field `json:"fields,omitempty"`
}

func (c Card) put(to *content) { to.Card = &c }

// Field is a line of a card. Short ones stand side by side.
type Field struct {
	Name  string `json:"name"`
	Value string `json:"value"`
	Short bool   `json:"short,omitempty"`
}

// Row of buttons.
type Row []Button

func (r Row) put(to *content) { to.Rows = append(to.Rows, r) }

// Button has a Name, of which [Bot.Button] hears, or a Link that it opens
// (https). What follows a ":" in its name is for the bot: [Press.Data].
type Button struct {
	Label string `json:"label"`
	Name  string `json:"name,omitempty"`
	Link  string `json:"link,omitempty"`
	Look  Look   `json:"look,omitempty"`
	Off   bool   `json:"off,omitempty"`
}

// Menu to choose from: [Bot.Menu] hears of it. Without Least nor Most, one is
// to be chosen.
type Menu struct {
	Name    string
	Hint    string
	Options []Choice
	Least   int
	Most    int
	Off     bool
}

func (m Menu) put(to *content) { to.Rows = append(to.Rows, m) }

// MarshalJSON is for clos-bot.
func (m Menu) MarshalJSON() ([]byte, error) {
	of := object{"name": m.Name, "options": m.Options}
	if m.Hint != "" {
		of["hint"] = m.Hint
	}
	if m.Least != 0 || m.Most != 0 {
		of["least"], of["most"] = m.Least, max(m.Most, m.Least, 1)
	}
	if m.Off {
		of["off"] = true
	}
	return json.Marshal(of)
}

// Choice of a menu. Its label is its value, without another.
type Choice struct {
	Value string `json:"value"`
	Label string `json:"label,omitempty"`
	About string `json:"about,omitempty"`
}

// Form to ask someone: [Bot.Form] hears of it.
type Form struct {
	Name      string
	Title     string
	Questions []Question
}

// Question of a form. Value is what is written there at first; Long makes it a
// paragraph.
type Question struct {
	Name     string
	Label    string
	Hint     string
	Value    string
	Optional bool
	Long     bool
}

// MarshalJSON is for clos-bot.
func (q Question) MarshalJSON() ([]byte, error) {
	return json.Marshal(struct {
		Name     string `json:"name"`
		Label    string `json:"label"`
		Hint     string `json:"hint,omitempty"`
		Value    string `json:"value,omitempty"`
		Required *bool  `json:"required,omitempty"`
		Long     bool   `json:"long,omitempty"`
	}{q.Name, q.Label, q.Hint, q.Value, unless(q.Optional), q.Long})
}

// unless is false if off is set, and nothing otherwise.
func unless(off bool) *bool {
	if !off {
		return nil
	}
	return new(bool)
}

// Person is someone. Names are chosen by people, and two may have the same: ID
// tells who it is.
type Person struct {
	ID   string `json:"id"`
	Name string `json:"name"`
}

// Member of a group.
type Member struct {
	Person
	Admin bool     `json:"admin"`
	Roles []string `json:"roles"`
}

// Place is where one can write: a channel, or a conversation with one person.
type Place struct {
	bot     *Bot
	Address string
}

// Send a message there.
func (p Place) Send(text string, parts ...Part) (*Sent, error) {
	return p.bot.sent(said{Do: "send", In: p.Address, Text: text, content: made(parts)})
}

// SendFile sends the file at path, with a text.
func (p Place) SendFile(path, text string) (*Sent, error) {
	return p.bot.sent(object{"do": "send_file", "in": p.Address, "path": path, "text": text})
}

// Channel of a group.
type Channel struct {
	Place
	Name string
}

// Group that the bot is in, as it was when an event came; who is in it is kept
// as it is now. Send writes to its first channel.
type Group struct {
	Place
	Name     string
	Channels []Channel
	Roles    []string
	// Gives has the roles that administrators leave to bots.
	Gives []string
	// Moderates tells whether the bot may delete the messages of others, and
	// put them out.
	Moderates bool
	// ReadsAll tells whether the bot is told all that is written there.
	ReadsAll bool

	mu      sync.RWMutex
	members map[string]Member
}

// Channel of this name, or nil.
func (g *Group) Channel(name string) *Channel {
	for i := range g.Channels {
		if g.Channels[i].Name == name {
			return &g.Channels[i]
		}
	}
	return nil
}

// Member of this ID, if they are in the group.
func (g *Group) Member(id string) (Member, bool) {
	g.mu.RLock()
	defer g.mu.RUnlock()
	m, ok := g.members[id]
	return m, ok
}

// Members of the group, in no order.
func (g *Group) Members() []Member {
	g.mu.RLock()
	defer g.mu.RUnlock()
	all := make([]Member, 0, len(g.members))
	for _, m := range g.members {
		all = append(all, m)
	}
	return all
}

// GiveRole gives someone one of g.Gives. An administrator has to be online for
// it to be done.
func (g *Group) GiveRole(who Person, role string) error {
	return g.do("give_role", who, object{"role": role})
}

// TakeRole takes back one of g.Gives.
func (g *Group) TakeRole(who Person, role string) error {
	return g.do("give_role", who, object{"role": role, "on": false})
}

// Remove puts someone out.
func (g *Group) Remove(who Person) error { return g.do("remove", who, object{}) }

// Ban removes someone for good.
func (g *Group) Ban(who Person) error { return g.do("remove", who, object{"ban": true}) }

func (g *Group) do(what string, who Person, of object) error {
	of["do"], of["group"], of["who"] = what, g.Address, who.ID
	return g.bot.done(of)
}

// Sent is a message, by its address: enough to change it, even much later.
type Sent struct {
	bot     *Bot
	Address string
}

// Edit replaces all of one of the bot's own: parts not given again are gone.
func (s Sent) Edit(text string, parts ...Part) error {
	return s.bot.done(said{Do: "edit", Message: s.Address, Text: text, content: made(parts)})
}

// Delete one of the bot's own, or another's where the bot moderates.
func (s Sent) Delete() error {
	return s.bot.done(object{"do": "delete", "message": s.Address})
}

// React with an emoji.
func (s Sent) React(emoji string) error {
	return s.bot.done(object{"do": "react", "message": s.Address, "emoji": emoji})
}

// Unreact takes a reaction back.
func (s Sent) Unreact(emoji string) error {
	return s.bot.done(object{"do": "react", "message": s.Address, "emoji": emoji, "on": false})
}

// File of a message.
type File struct {
	Name string `json:"name"`
	Mime string `json:"mime"`
	Size int64  `json:"size"`
}

// Reaction to a message, and whose.
type Reaction struct {
	Emoji string   `json:"emoji"`
	By    []Person `json:"by"`
}

// Message that the bot was told.
type Message struct {
	Sent
	Place  Place
	Author Person
	Text   string
	// Group is nil in a conversation with one person.
	Group *Group
	// Mine tells whether the bot wrote it.
	Mine bool
	// Mentioned tells whether it names the bot.
	Mentioned bool
	// ReplyTo is nil if it answers nothing.
	ReplyTo *Sent
	// File is nil without one.
	File      *File
	Reactions []Reaction
	Time      time.Time
	// Args is what follows the name of a command, as it was written.
	Args string
}

// Reply to it.
func (m *Message) Reply(text string, parts ...Part) (*Sent, error) {
	return m.bot.sent(said{Do: "reply", To: m.Address, Text: text, content: made(parts)})
}

// Send in the same place, without answering it.
func (m *Message) Send(text string, parts ...Part) (*Sent, error) {
	return m.Place.Send(text, parts...)
}

// SaveFile returns once the file of the message is at path. It fails if a
// file is already there.
func (m *Message) SaveFile(path string) error { return m.bot.save(m.Address, path) }

// Press tells that someone used a button, a menu or a form of the bot. Only
// they see what Aside and Ask show.
type Press struct {
	bot     *Bot
	Address string
	// Message is the one that holds it.
	Message Sent
	Place   Place
	Group   *Group
	Author  Person
	Name    string
	// Data is what follows the ":" in its name.
	Data string
	// Values are those chosen in a menu.
	Values []string
	// Answers to a form.
	Answers map[string]string
}

// Aside tells them something.
func (p *Press) Aside(text string) error {
	return p.bot.done(object{"do": "aside", "to": p.Address, "text": text})
}

// Ask opens a form for them.
func (p *Press) Ask(f Form) error {
	return p.bot.done(object{
		"do": "form", "to": p.Address, "name": f.Name, "title": f.Title, "questions": f.Questions,
	})
}

type object = map[string]any

// said is what sends or changes a message.
type said struct {
	Do      string `json:"do"`
	In      string `json:"in,omitempty"`
	To      string `json:"to,omitempty"`
	Message string `json:"message,omitempty"`
	Text    string `json:"text"`
	content
}

func groupOf(address string) string {
	group, _, _ := strings.Cut(address, "/")
	return group
}
