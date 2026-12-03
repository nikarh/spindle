/** Class names joined, the missing ones (a CSS module class may be undefined to the type checker) left out. */
export function cx(...names: (string | false | null | undefined)[]): string {
  return names.filter((n) => typeof n === 'string' && n !== '').join(' ')
}
