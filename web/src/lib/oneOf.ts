/** Whether `value` is one of `values`: narrows what a select, a grid cell or the URL gave back. */
export function oneOf<T extends string>(values: readonly T[], value: unknown): value is T {
  return (values as readonly unknown[]).includes(value)
}
