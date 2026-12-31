/** The options of a command. */

import type { Json, Person } from "./model.ts";

/** One option, which gives the handler a `T`. */
export class Option<T> {
  declare readonly given: T;
  readonly made: Json;

  constructor(made: Json) {
    this.made = made;
  }

  /** The command does without it. */
  optional(): Option<T | undefined> {
    return new Option({ ...this.made, required: false });
  }
}

export type Options = Record<string, Option<any>>;
export type Given<O extends Options> = { [K in keyof O]: O[K]["given"] };

const kind = (kind: string, about?: string, more?: Json) =>
  new Option<any>({ ...(about && { about }), kind, ...more });

export const text = (about?: string): Option<string> => kind("text", about);
/** A whole number. */
export const number = (about?: string): Option<number> => kind("number", about);
export const person = (about?: string): Option<Person> => kind("person", about);
/** One of these. */
export const choice = <const C extends readonly string[]>(
  choices: C,
  about?: string,
): Option<C[number]> => kind("choice", about, { choices });
