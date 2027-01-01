/** Explicitly choose an empty draft at creation; never bypass the chooser.
 *  Resource forms open the chooser as a dialog; application creation shows it as a page section. */
export async function startBlank(page, name = 'New draft') {
  const dialog = page.getByRole('dialog').filter({ has: page.getByRole('heading', { name: /^(选择创建方式|Choose how to start)$/ }) });
  const source = page.locator('[data-workflow-source-step]');
  const chooser = dialog.or(page.locator('section[data-template-selection]')).or(source);
  await chooser.first().waitFor();
  const scope = (await source.count()) ? source : (await dialog.count()) ? dialog : page.locator('section[data-template-selection]');
  await scope.getByRole('button', { name: /^(空白创建|Start blank)$/ }).click();
  if (await source.count()) {
    const wizard = page.locator('[data-workflow-creation-dialog]');
    await wizard.getByRole('button', { name: /^(下一步|Next)$/ }).click();
    await wizard.locator('[data-workflow-name-step] input').fill(name);
    await wizard.getByRole('button', { name: /^(进入画布|Enter canvas)$/ }).click();
  }
  await scope.waitFor({ state: 'hidden' });
}
