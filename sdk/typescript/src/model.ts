/** What a bot is told of, and what it makes. */

import type { Bot } from "./bot.ts";

export type Json = Record<string, any>;
export type Color = "red" | "orange" | "yellow" | "green" | "teal" | "blue" | "purple" | "pink";
export type Look = "plain" | "primary" | "danger";

/** Something the bot asked could not be done; its message says why. */
export class Failed extends Error {
  override name = "Failed";
}

// ----------------------------------------------------------- what is written

/** A line of a card. Short ones stand side by side. */
export interface Field {
  name: string;
  value: string;
  short?: boolean;
}

/** What frames the text of a message. */
export interface Card {
  title?: string;
  color?: Color;
  fields?: Field[];
}

/** `bot.button(name)` hears of it. What follows a `:` in `name` is for the
 * bot: `press.data`. */
export interface Button {
  label: string;
  name: string;
  look?: Look;
  off?: boolean;
}

/** A button that opens a page (https). */
export interface Link {
  label: string;
  link: string;
}

/** One of a menu. Its label is its value, without another. */
export interface Choice {
  value: string;
  label?: string;
  about?: string;
}

/** `bot.menu(name)` hears of what is chosen: `press.values`. One, unless
 * `least` and `most` say otherwise. */
export interface Menu {
  name: string;
  options: (Choice | string)[];
  hint?: string;
  least?: number;
  most?: number;
  off?: boolean;
}

export type Row = (Button | Link)[] | Menu;

/** Needed, unless `required` is false. `value` is what is written there at
 * first; `long` makes it a paragraph. */
export interface Question {
  name: string;
  label: string;
  hint?: string;
  value?: string;
  required?: boolean;
  long?: boolean;
}

/** `bot.form(name)` hears of what is filled in: `press.answers`. */
export interface Form {
  name: string;
  title: string;
  questions: Question[];
}

/** A text, or all that a message can hold. */
export type Content = string | { text?: string; card?: Card; rows?: Row[] };

export function body(content: Content): Json {
  if (typeof content === "string") return { text: content };
  const { text = "", card, rows } = content;
  return {
    text,
    ...(card && { card }),
    ...(rows?.length && { rows: rows.map(row) }),
  };
}

function row(r: Row): unknown {
  if (Array.isArray(r)) return r;
  return { ...r, options: r.options.map((o) => (typeof o === "string" ? { value: o } : o)) };
}

// ------------------------------------------------------------- what there is

/** Names are chosen by people, and two may have the same: `id` tells who it
 * is. */
export interface Person {
  readonly id: string;
  readonly name: string;
}

export interface Member extends Person {
  readonly admin: boolean;
  readonly roles: readonly string[];
}

/** Where one can write: a channel, or a conversation with one person. */
export class Place {
  readonly #bot: Bot;
  readonly address: string;

  constructor(bot: Bot, address: string) {
    this.#bot = bot;
    this.address = address;
  }

  send(content: Content): Promise<Sent> {
    return this.#bot.ask({ do: "send", in: this.address, ...body(content) }) as Promise<Sent>;
  }

  sendFile(path: string, text = ""): Promise<Sent> {
    return this.#bot.ask({ do: "send_file", in: this.address, path, text }) as Promise<Sent>;
  }
}

export class Channel extends Place {
  readonly name: string;

  constructor(bot: Bot, address: string, name: string) {
    super(bot, address);
    this.name = name;
  }
}

/** A group that the bot is in, kept as it is now. `send` writes to its first
 * channel. */
export class Group extends Place {
  readonly #bot: Bot;
  readonly name: string;
  readonly channels: readonly Channel[];
  /** By id. */
  readonly members: ReadonlyMap<string, Member>;
  readonly roles: readonly string[];
  /** The roles that administrators leave to bots. */
  readonly gives: readonly string[];
  /** Whether the bot may delete the messages of others, and put them out. */
  readonly moderates: boolean;
  /** Whether the bot is told all that is written there. */
  readonly readsAll: boolean;

  constructor(bot: Bot, g: Json) {
    super(bot, g.in);
    this.#bot = bot;
    this.name = g.name;
    this.channels = g.channels.map((c: Json) => new Channel(bot, c.in, c.name));
    this.members = new Map(g.members.map((m: Json) => [m.id, member(m)]));
    this.roles = g.roles;
    this.gives = g.gives;
    this.moderates = g.moderates;
    this.readsAll = g.reads_all;
  }

  channel(name: string): Channel | undefined {
    return this.channels.find((c) => c.name === name);
  }

  /** One of `gives`. An administrator has to be online for it to be done. */
  giveRole(who: Person, role: string): Promise<void> {
    return this.#do("give_role", who, { role });
  }

  takeRole(who: Person, role: string): Promise<void> {
    return this.#do("give_role", who, { role, on: false });
  }

  remove(who: Person): Promise<void> {
    return this.#do("remove", who, {});
  }

  /** Remove someone for good. */
  ban(who: Person): Promise<void> {
    return this.#do("remove", who, { ban: true });
  }

  #do(what: string, who: Person, more: Json): Promise<void> {
    const ask = { do: what, group: this.address, who: who.id, ...more };
    return this.#bot.ask(ask) as Promise<void>;
  }
}

export function member(m: Json): Member {
  return { id: m.id, name: m.name, admin: m.admin, roles: m.roles ?? [] };
}

/** A message, by its address: enough to change it, even much later. */
export class Sent {
  readonly #bot: Bot;
  readonly address: string;

  constructor(bot: Bot, address: string) {
    this.#bot = bot;
    this.address = address;
  }

  /** Replace all of one of the bot's own: a card or buttons not given again
   * are gone. */
  edit(content: Content): Promise<void> {
    return this.#do("edit", body(content));
  }

  /** One of the bot's own, or another's where the bot moderates. */
  delete(): Promise<void> {
    return this.#do("delete", {});
  }

  react(emoji: string): Promise<void> {
    return this.#do("react", { emoji });
  }

  unreact(emoji: string): Promise<void> {
    return this.#do("react", { emoji, on: false });
  }

  #do(what: string, more: Json): Promise<void> {
    return this.#bot.ask({ do: what, message: this.address, ...more }) as Promise<void>;
  }
}

export interface File {
  readonly name: string;
  readonly mime: string;
  readonly size: number;
}

export interface Reaction {
  readonly emoji: string;
  readonly by: readonly Person[];
}

export class Message extends Sent {
  readonly #bot: Bot;
  readonly place: Place;
  readonly author: Person;
  readonly text: string;
  /** None in a conversation with one person. */
  readonly group: Group | undefined;
  /** Whether the bot wrote it. */
  readonly mine: boolean;
  /** Whether it names the bot. */
  readonly mentioned: boolean;
  readonly replyTo: Sent | undefined;
  readonly file: File | undefined;
  readonly reactions: readonly Reaction[];
  readonly time: Date;
  /** What follows the name of a command, as it was written. */
  readonly args: string;

  constructor(bot: Bot, e: Json) {
    super(bot, e.message);
    this.#bot = bot;
    this.place = bot.place(e.in);
    this.author = bot.known(e.from, e.in);
    this.text = e.text;
    this.group = bot.group(e.in);
    this.mine = e.mine;
    this.mentioned = e.mentioned;
    this.replyTo = e.reply_to ? new Sent(bot, e.reply_to) : undefined;
    this.file = e.file ?? undefined;
    this.reactions = e.reactions.map((r: Json) => ({
      emoji: r.emoji,
      by: r.by.map((p: Person) => bot.known(p, e.in)),
    }));
    this.time = new Date(e.time);
    this.args = e.command?.args ?? "";
  }

  reply(content: Content): Promise<Sent> {
    return this.#bot.ask({ do: "reply", to: this.address, ...body(content) }) as Promise<Sent>;
  }

  /** In the same place, without answering it. */
  send(content: Content): Promise<Sent> {
    return this.place.send(content);
  }

  /** Done once the file is there. It fails if a file is already at `path`. */
  saveFile(path: string): Promise<void> {
    return this.#bot.save(this.address, path);
  }
}

/** Someone used a button, a menu or a form of the bot. Only they see what
 * `aside` and `ask` show. */
export class Press {
  readonly #bot: Bot;
  readonly address: string;
  /** The one that holds it. */
  readonly message: Sent;
  readonly place: Place;
  readonly group: Group | undefined;
  readonly author: Person;
  readonly name: string;
  /** What follows the `:` in its name. */
  readonly data: string;
  readonly values: readonly string[];
  readonly answers: Readonly<Record<string, string>>;

  constructor(bot: Bot, e: Json) {
    this.#bot = bot;
    this.address = e.act;
    this.message = new Sent(bot, e.message);
    this.place = bot.place(e.in);
    this.group = bot.group(e.in);
    this.author = bot.known(e.from, e.in);
    [this.name, this.data] = split(e.name);
    this.values = e.values ?? [];
    this.answers = e.answers ?? {};
  }

  aside(text: string): Promise<void> {
    return this.#bot.ask({ do: "aside", to: this.address, text }) as Promise<void>;
  }

  /** Open a form for them. */
  ask(form: Form): Promise<void> {
    return this.#bot.ask({ do: "form", to: this.address, ...form }) as Promise<void>;
  }
}

/** The name of a part, and what follows its first `:`. */
export function split(name: string): [string, string] {
  const at = name.indexOf(":");
  return at < 0 ? [name, ""] : [name.slice(0, at), name.slice(at + 1)];
}

/** Someone, in a group. */
export interface MemberEvent {
  readonly group: Group;
  readonly who: Person;
}
