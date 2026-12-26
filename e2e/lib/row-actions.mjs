/**
 * An action of a list row by name, whether it has its own icon or sits in the
 * row's "more" menu, which is opened when needed. `row` is a table or phone row.
 */
export async function rowAction(row, name) {
  await row.waitFor();
  const page = row.page();
  const icon = row.locator('[data-row-action]').and(page.getByLabel(name, { exact: true }));
  if (await icon.count()) return icon.first();
  await row.locator('[data-row-actions-more]').click();
  return page.getByRole('menuitem', { name, exact: true });
}
