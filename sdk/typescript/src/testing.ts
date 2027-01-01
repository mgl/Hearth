/** Test a bot without Hearth.
 *
 *     const trial = await Trial.of(bot);
 *     const [answer] = await trial.command("roll", { dice: "2d6" });
 *     assert.match(answer!.text, /^🎲/);
 */

import type { Bot } from "./bot.ts";
import type { Json, Person } from "./model.ts";

const GROUP = `group:${"ab".repeat(16)}`;

/** Something the bot asked for: `what.do`, and the rest of it. */
export class Did {
  readonly what: Json;

  constructor(what: Json) {
    this.what = what;
  }

  get do(): string {
    return this.what.do;
  }

  get text(): string {
    return this.what.text ?? "";
  }

  /** The names of the buttons of a message. */
  get buttons(): string[] {
    const rows: unknown[] = this.what.rows ?? [];
    return rows.flatMap((r) => (Array.isArray(r) ? r.flatMap((b) => b.name ?? []) : []));
  }
}

export interface From {
  /** Ann, unless told otherwise. */
  author?: Person;
  /** In a conversation with the bot alone. */
  private?: boolean;
}

/** A bot in a group called Games, with Ann, an administrator, and Bob.
 *
 * Each method gives what the bot did about it, once its handlers are done.
 * Everything it asks for is done, but what `refuses` names, such as "edit". */
export class Trial {
  readonly ann: Person = { id: "ann", name: "Ann" };
  readonly bob: Person = { id: "bob", name: "Bob" };
  /** What the bot did as it started. */
  started: Did[] = [];
  readonly #bot: Bot;
  readonly #refuses: readonly string[];
  #did: Did[] = [];
  /** The message whose parts are used: the last that the bot sent with some.
   * Keep it to come back to that one. */
  on = `${GROUP}#1`;
  #told: Json[] = [];
  #ids = 0;

  private constructor(bot: Bot, refuses: readonly string[]) {
    this.#bot = bot;
    this.#refuses = refuses;
    bot.write = (line) => this.#asked(JSON.parse(line));
  }

  static async of(bot: Bot, { refuses = [] }: { refuses?: string[] } = {}): Promise<Trial> {
    const trial = new Trial(bot, refuses);
    const me = { id: "bot", name: "Bot" };
    const group = {
      in: GROUP,
      name: "Games",
      channels: [{ in: `${GROUP}/general`, name: "general" }],
      members: [
        { ...trial.ann, admin: true },
        { ...trial.bob, admin: false },
        { ...me, admin: false },
      ],
      roles: ["Player"],
      gives: ["Player"],
      moderates: true,
      reads_all: true,
    };
    trial.started = await trial.tell({ event: "ready", bot: me, groups: [group] });
    return trial;
  }

  /** Someone writes this. `more` is what else the event holds. */
  says(text: string, from: From = {}, more: Json = {}): Promise<Did[]> {
    const author = from.author ?? this.ann;
    const conv = from.private ? `person:${author.id}` : GROUP;
    return this.tell({
      event: "message",
      message: `${conv}#${++this.#ids}`,
      in: from.private ? conv : `${GROUP}/general`,
      from: author,
      mine: false,
      group: from.private ? null : "Games",
      channel: from.private ? null : "general",
      text,
      command: null,
      mentioned: false,
      reply_to: null,
      file: null,
      reactions: [],
      time: 0,
      ...more,
    });
  }

  /** Someone gives a command, with these options. */
  command(
    name: string,
    options: Record<string, string | number | Person> = {},
    from: From = {},
  ): Promise<Did[]> {
    const args = Object.values(options)
      .map((o) => (typeof o === "object" ? `@${o.name}` : o))
      .join(" ");
    const command = { name, args, options, wrong: null };
    return this.says(`/${name} ${args}`.trim(), from, { command });
  }

  /** Someone uses a button. */
  press(name: string, author?: Person): Promise<Did[]> {
    return this.#act(name, author, {});
  }

  /** Someone chooses in a menu. */
  choose(name: string, values: string[], author?: Person): Promise<Did[]> {
    return this.#act(name, author, { values });
  }

  /** Someone fills a form. */
  fill(name: string, answers: Record<string, string>, author?: Person): Promise<Did[]> {
    return this.#act(name, author, { answers });
  }

  joins(who: Person): Promise<Did[]> {
    return this.tell({ event: "joined", group: GROUP, member: { ...who, admin: false } });
  }

  leaves(who: Person): Promise<Did[]> {
    return this.tell({ event: "gone", group: GROUP, who });
  }

  #act(name: string, author: Person = this.ann, more: Json): Promise<Did[]> {
    const conv = this.on.split("#", 1)[0]!;
    return this.tell({
      event: "act",
      act: `${this.on}!${++this.#ids}!${author.id}`,
      message: this.on,
      in: conv === GROUP ? `${GROUP}/general` : conv,
      from: author,
      name,
      ...more,
    });
  }

  /** Tell the bot anything `hearth-bot` can. */
  async tell(...events: Json[]): Promise<Did[]> {
    this.#did = [];
    this.#told = events;
    while (this.#told.length || this.#bot.running.size) {
      const event = this.#told.shift();
      if (event) this.#bot.tell(JSON.stringify(event));
      // a turn for the handlers, and then for what they waited for
      await new Promise(setImmediate);
    }
    return this.#did;
  }

  #asked({ tag, ...what }: Json): void {
    this.#did.push(new Did(what));
    if (this.#refuses.includes(what.do)) {
      this.#told.unshift({ event: "failed", tag, why: "refused" });
      return;
    }
    const done: Json = { event: "done", tag };
    if (["send", "reply", "send_file"].includes(what.do)) {
      const conv = String(what.in ?? what.to).split(/[#/]/, 1)[0];
      done.message = `${conv}#${++this.#ids}`;
      if (what.rows) this.on = done.message;
    }
    this.#told.unshift(done);
    if (what.do === "save_file") {
      this.#told.splice(1, 0, { event: "saved", message: what.message });
    }
  }
}
