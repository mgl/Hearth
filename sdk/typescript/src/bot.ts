/** The bot: what it answers to, and its talk with `hearth-bot`. */

import { createInterface } from "node:readline";
import {
  Failed,
  Group,
  type Json,
  type Member,
  type MemberEvent,
  Message,
  member,
  type Person,
  Place,
  Press,
  Sent,
  split,
} from "./model.ts";
import type { Given, Options } from "./options.ts";

type Done = unknown;

/** What a bot can hear of. */
export interface Events {
  /** Each time the bot starts. */
  ready: () => Done;
  /** Any message but a command of the bot. */
  message: (message: Message) => Done;
  /** The text or the reactions of a message changed. The bot's own too. */
  change: (message: Message) => Done;
  delete: (message: Sent) => Done;
  /** Someone is new in a group. */
  join: (event: MemberEvent) => Done;
  /** Someone is no longer in a group. */
  leave: (event: MemberEvent) => Done;
  /** The name or the roles of someone changed. */
  member: (event: MemberEvent) => Done;
  /** The bot is in a new group, or a group changed. */
  group: (group: Group) => Done;
  /** The bot is no longer in a group. */
  left: (group: Group) => Done;
}

interface Command {
  made: Json;
  run: (message: Message, given: any) => Done;
}

/** Something asked, on its way already. A failure that nobody waits for goes to
 * the log, and does not end the program. */
class Asked<T> extends Promise<T> {
  #waited = false;

  static override get [Symbol.species]() {
    return Promise;
  }

  static of<T>(): { asked: Asked<T>; resolve: (value: T) => void; reject: (why: Error) => void } {
    let resolve!: (value: T) => void;
    let fail!: (why: Error) => void;
    const asked = new Asked<T>((done, failed) => {
      resolve = done;
      fail = failed;
    });
    const reject = (why: Error) => {
      if (!asked.#waited) {
        console.error(why.message);
        super.prototype.then.call(asked, null, () => {});
      }
      fail(why);
    };
    return { asked, resolve, reject };
  }

  override then<A = T, B = never>(
    done?: ((value: T) => A | PromiseLike<A>) | null,
    failed?: ((why: any) => B | PromiseLike<B>) | null,
  ): Promise<A | B> {
    this.#waited = true;
    return super.then(done, failed);
  }
}

interface Waiting {
  what: string;
  resolve: (value: Sent | undefined) => void;
  reject: (why: Error) => void;
}

export class Bot {
  /** The bot, once it is ready. */
  me: Person = { id: "", name: "" };
  readonly #groups = new Map<string, Group>();
  readonly #commands = new Map<string, Command>();
  readonly #acts = new Map<string, (press: Press) => Done>();
  readonly #heard = new Map<string, ((...what: any[]) => Done)[]>();
  readonly #waits = new Map<number, Waiting>();
  readonly #saves = new Map<string, (() => void)[]>();
  #tag = 0;
  /** @internal */
  write: (line: string) => void = () => {};
  /** @internal The handlers at work. */
  readonly running = new Set<Promise<void>>();

  /** Those it is in, by address. */
  get groups(): ReadonlyMap<string, Group> {
    return this.#groups;
  }

  // ----------------------------------------------------- what it answers to

  /** `/name`. When an option is missing or wrong, the bot answers how to
   * write it. */
  command<O extends Options>(
    name: string,
    { about, options }: { about?: string; options?: O },
    run: (message: Message, given: Given<O>) => Done,
  ): this {
    const all = Object.entries(options ?? {}).map(([name, o]) => ({ name, ...o.made }));
    const made = { name, ...(about && { about }), ...(all.length && { options: all }) };
    this.#commands.set(name.toLowerCase(), { made, run });
    return this;
  }

  /** A button of this name, whatever follows a `:` in it. */
  button(name: string, run: (press: Press) => Done): this {
    this.#acts.set(`button ${name}`, run);
    return this;
  }

  menu(name: string, run: (press: Press) => Done): this {
    this.#acts.set(`menu ${name}`, run);
    return this;
  }

  form(name: string, run: (press: Press) => Done): this {
    this.#acts.set(`form ${name}`, run);
    return this;
  }

  on<E extends keyof Events>(event: E, run: Events[E]): this {
    this.#heard.set(event, [...(this.#heard.get(event) ?? []), run]);
    return this;
  }

  // ----------------------------------------------------------- what it asks

  /** The conversation with someone who has the bot as a contact. */
  person(who: Person): Place {
    return new Place(this, `person:${who.id}`);
  }

  /** Ask `hearth-bot` for something: the message it sent, if it did. It is on
   * its way whether or not the promise is waited for, and a failure that
   * nobody waits for goes to the log. */
  ask(what: Json): Promise<Sent | undefined> {
    const tag = ++this.#tag;
    const { asked, resolve, reject } = Asked.of<Sent | undefined>();
    this.#waits.set(tag, { what: what.do, resolve, reject });
    this.write(JSON.stringify({ ...what, tag }));
    return asked;
  }

  /** @internal */
  save(message: string, path: string): Promise<void> {
    const { asked, resolve, reject } = Asked.of<void>();
    const others = this.#saves.get(message) ?? [];
    this.#saves.set(message, [...others, resolve]);
    this.ask({ do: "save_file", message, path }).catch((why) => {
      const waiting = this.#saves.get(message)?.filter((s) => s !== resolve);
      this.#saves.set(message, waiting ?? []);
      reject(why);
    });
    return asked;
  }

  // --------------------------------------------------------- what it is told

  group(address: string): Group | undefined {
    return this.#groups.get(address.split("/", 1)[0]!);
  }

  place(address: string): Place {
    const channel = this.group(address)?.channels.find((c) => c.address === address);
    return channel ?? new Place(this, address);
  }

  /** @internal Someone, as a member if they are one there. */
  known(who: Person, address: string): Person {
    return this.group(address)?.members.get(who.id) ?? who;
  }

  /** @internal One line of `hearth-bot`. */
  tell(line: string): void {
    const e: Json = JSON.parse(line);
    switch (e.event) {
      case "done":
        return this.#answered(e);
      case "failed":
        return this.#answered(e, new Failed(e.why));
      case "ready": {
        this.me = e.bot;
        this.#groups.clear();
        for (const g of e.groups) this.#groups.set(g.in, new Group(this, g));
        const commands = [...this.#commands.values()].map((c) => c.made);
        if (commands.length) this.#start(() => this.ask({ do: "commands", commands }));
        return this.#hear("ready");
      }
      case "message":
        return this.#message(e);
      case "changed":
        return this.#hear("change", new Message(this, e));
      case "deleted":
        return this.#hear("delete", new Sent(this, e.message));
      case "act":
        return this.#act(e);
      case "saved": {
        const saves = this.#saves.get(e.message) ?? [];
        this.#saves.delete(e.message);
        for (const done of saves) done();
        return;
      }
      case "group": {
        const group = new Group(this, e);
        this.#groups.set(group.address, group);
        return this.#hear("group", group);
      }
      case "left": {
        const group = this.#groups.get(e.group);
        this.#groups.delete(e.group);
        if (group) this.#hear("left", group);
        return;
      }
      case "joined":
        return this.#member("join", e);
      case "member":
        return this.#member("member", e);
      case "gone":
        return this.#member("leave", e);
      // others can come
    }
  }

  #member(what: "join" | "member" | "leave", e: Json): void {
    const group = this.#groups.get(e.group);
    if (!group) return;
    // one map for all its views: a group can be large
    const members = group.members as Map<string, Member>;
    if (e.member) {
      const who = member(e.member);
      members.set(who.id, who);
      return this.#hear(what, { group, who });
    }
    const who: Person = members.get(e.who.id) ?? e.who;
    members.delete(who.id);
    this.#hear(what, { group, who });
  }

  #message(e: Json): void {
    const message = new Message(this, e);
    const command = e.command && this.#commands.get(e.command.name);
    if (!command) return this.#hear("message", message);
    if (e.command.wrong) return this.#start(() => message.reply(e.command.wrong));
    const given = Object.entries(e.command.options as Json).map(([name, value]) => [
      name,
      typeof value === "object" ? this.known(value, e.in) : value,
    ]);
    this.#start(() => command.run(message, Object.fromEntries(given)));
  }

  #act(e: Json): void {
    const kind = e.values ? "menu" : e.answers ? "form" : "button";
    const [name] = split(e.name);
    const run = this.#acts.get(`${kind} ${e.name}`) ?? this.#acts.get(`${kind} ${name}`);
    if (!run) return console.error(`no ${kind} is called ${name}`);
    this.#start(() => run(new Press(this, e)));
  }

  #answered(e: Json, why?: Failed): void {
    const waiting = this.#waits.get(e.tag);
    this.#waits.delete(e.tag);
    if (!waiting) return console.error(e.why ?? "an answer to nothing");
    if (!why) return waiting.resolve(e.message ? new Sent(this, e.message) : undefined);
    why.message = `${waiting.what}: ${why.message}`;
    waiting.reject(why);
  }

  // ----------------------------------------------------------------- running

  #hear(event: keyof Events, ...what: unknown[]): void {
    for (const run of this.#heard.get(event) ?? []) this.#start(() => run(...what));
  }

  #start(run: () => Done): void {
    const work = (async () => {
      try {
        await run();
      } catch (why) {
        console.error(why instanceof Failed ? why.message : why);
      }
    })();
    this.running.add(work);
    void work.then(() => this.running.delete(work));
  }

  /** Talk with `hearth-bot` until it stops. What the program logs with
   * `console` goes to the log: the standard output is taken. */
  async run(): Promise<void> {
    globalThis.console = new console.Console(process.stderr);
    this.write = (line) => void process.stdout.write(`${line}\n`);
    for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
      try {
        this.tell(line);
      } catch (why) {
        console.error("not understood:", why);
      }
    }
  }
}
