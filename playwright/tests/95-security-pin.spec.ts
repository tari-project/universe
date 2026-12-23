import { test, expect } from '../helpers/fixtures';
import { sel } from '../helpers/selectors';
import { TEST_WALLET } from '../helpers/test-wallet';
import { openSettingsTab, setToggleState } from '../helpers/settings';
import { answerPinPrompt, TEST_PIN, WRONG_PIN } from '../helpers/pin';
import { ensureBalance } from '../helpers/wait-for';
import { McpClient, waitForMcpUp } from '../helpers/mcp-client';
import type { Page } from '@playwright/test';

/** Security gates after 01-wallet-integrity created the PIN before mining. */
test.describe.serial('Security PIN', () => {
  let mcpToken = '';

  async function openSendModal(page: Page) {
    const sendBtn = page.locator(sel.send.button);
    await sendBtn.waitFor({ state: 'visible', timeout: 15_000 });
    await sendBtn.click({ timeout: 5_000 });
    await page.locator(sel.send.addressInput).waitFor({ state: 'visible', timeout: 10_000 });
  }

  /** Fill the address until backend validation shows the green check. */
  async function fillValidAddress(page: Page, timeout = 120_000) {
    const addressInput = page.locator(sel.send.addressInput);
    const valid = page.locator('svg[fill="#009E54"], svg path[fill="#009E54"]').first();
    const deadline = Date.now() + timeout;
    while (Date.now() < deadline) {
      await addressInput.fill('');
      await addressInput.fill(TEST_WALLET.address);
      const ok = await valid.waitFor({ state: 'visible', timeout: 10_000 }).then(
        () => true,
        () => false
      );
      if (ok) return;
    }
    throw new Error(`Address validation did not resolve within ${timeout}ms`);
  }

  test('seed words are PIN-gated: wrong PIN keeps them hidden', async ({ appPage: page }) => {
    await openSettingsTab(page, 'wallet');
    const seedToggle = page.locator(sel.settings.seedToggle).first();
    const seedDisplay = page.locator(sel.settings.seedWordsDisplay).first();

    // --- Wrong PIN: prompt closes, seed words stay hidden ---
    await seedToggle.click({ timeout: 5_000 });
    await page.locator(sel.pin.input).waitFor({ state: 'visible', timeout: 15_000 });
    await answerPinPrompt(page, WRONG_PIN);
    await page.waitForTimeout(2_000);
    expect(await seedDisplay.textContent()).toContain('*');

    // --- Correct PIN: seed words reveal and match the vault ---
    await seedToggle.click({ timeout: 5_000 });
    await page.locator(sel.pin.input).waitFor({ state: 'visible', timeout: 15_000 });
    await answerPinPrompt(page, TEST_PIN);

    await expect
      .poll(
        async () => {
          const text = (await seedDisplay.textContent().catch(() => '')) ?? '';
          return text
            .split(/\d+\./)
            .map((w) => w.trim())
            .filter((w) => w.length > 0);
        },
        { timeout: 30_000 }
      )
      .toEqual(TEST_WALLET.seedWords);
  });

  test('send prompts for the PIN before broadcasting', async ({ appPage: page }) => {
    test.setTimeout(600_000);
    await ensureBalance(page, 2, 300_000);

    await openSendModal(page);
    await fillValidAddress(page);
    const amountInput = page.locator(sel.send.amountInput);
    await expect(amountInput).toBeEnabled({ timeout: 10_000 });
    await amountInput.fill('1');
    await page.locator(sel.send.messageInput).fill(`pw-pin-send-${Date.now()}`);

    const reviewBtn = page.locator(sel.send.reviewButton);
    await expect(reviewBtn).toBeEnabled({ timeout: 5_000 });
    await reviewBtn.click({ timeout: 5_000 });

    const confirmBtn = page.locator(sel.send.confirmButton);
    await confirmBtn.waitFor({ state: 'visible', timeout: 10_000 });
    await confirmBtn.click({ timeout: 10_000 });

    // The PIN delta: signing now demands the PIN.
    await page.locator(sel.pin.input).waitFor({ state: 'visible', timeout: 30_000 });
    await answerPinPrompt(page, TEST_PIN);

    // The rest of the flow is unchanged from 04 — confirm it completes.
    await expect(page.getByText(/on the way/i).first()).toBeVisible({ timeout: 60_000 });
    await expect(page.getByText(/You're Done/i).first()).toBeVisible({ timeout: 60_000 });
    const doneBtn = page.locator(sel.send.doneButton);
    await doneBtn.waitFor({ state: 'visible', timeout: 10_000 });
    await doneBtn.click({ timeout: 5_000 });
  });

  test('MCP: token reveal and the transaction tier are PIN-gated', async ({ appPage: page }) => {
    await openSettingsTab(page, 'mcp');

    // 10-mcp-server revoked the token, so MCP is disabled — enable it
    // fresh; a new token gets generated. Gate on the real listener so the
    // send test's client (below) doesn't race the socket coming up.
    await page.locator(sel.mcp.serverToggle).waitFor({ state: 'visible', timeout: 15_000 });
    await setToggleState(page, sel.mcp.serverToggle, true);
    await waitForMcpUp(19222, 30_000);

    // Reveal now runs through the PIN prompt.
    await page.locator(sel.mcp.tokenReveal).click({ timeout: 10_000 });
    await page.locator(sel.pin.input).waitFor({ state: 'visible', timeout: 15_000 });
    await answerPinPrompt(page, TEST_PIN);
    const tokenValue = page.locator(sel.mcp.tokenValue);
    await expect(tokenValue).toHaveText(/^tu_[A-Za-z0-9_-]{16,}$/, { timeout: 15_000 });
    mcpToken = ((await tokenValue.textContent()) ?? '').trim();

    // Enabling the transaction tier requires the PIN too.
    const txTier = page.locator(sel.mcp.tierTransactions);
    await txTier.waitFor({ state: 'visible', timeout: 15_000 });
    await expect(txTier).not.toBeChecked(); // off by default
    // The tier toggle opens a PIN prompt; click once and answer it, then
    // confirm the state took. (Don't use the converging helper here — each
    // extra click would raise another PIN prompt.)
    await txTier.locator('..').click({ timeout: 5_000 });
    await page.locator(sel.pin.input).waitFor({ state: 'visible', timeout: 15_000 });
    await answerPinPrompt(page, TEST_PIN);
    await expect(txTier).toBeChecked({ timeout: 15_000 });
  });

  test('MCP send_transaction: in-app approval — deny, then approve', async ({ appPage: page }) => {
    test.setTimeout(600_000);
    expect(mcpToken, 'token captured by the reveal test').toMatch(/^tu_/);

    // Fresh page (fixture): make sure the server socket is up before the
    // client connects — the UI enabled it in the previous test, but the
    // listener readiness is what this raw HTTP client actually needs.
    await waitForMcpUp(19222, 30_000);
    const client = new McpClient('http://127.0.0.1:19222', mcpToken);
    await client.initialize();

    // --- Deny: the tool call returns an error, no PIN is ever asked ---
    const denyCall = client.callTool('send_transaction', { destination: TEST_WALLET.address, amount: '1' }, 150_000);
    const denyCountdown = page.locator(sel.mcp.txCountdown);
    await denyCountdown.waitFor({ state: 'visible', timeout: 30_000 });
    await page.locator('[data-testid="modal-back"]').click({ timeout: 10_000 });
    const denied = await denyCall;
    expect(denied.isError).toBe(true);
    expect(denied.text).toMatch(/denied/i);

    // --- Approve: confirm → PIN → the transaction goes through ---
    const approveCall = client.callTool('send_transaction', { destination: TEST_WALLET.address, amount: '1' }, 150_000);
    await denyCountdown.waitFor({ state: 'visible', timeout: 30_000 });
    await page.locator(sel.send.confirmButton).click({ timeout: 10_000 });

    // Signing triggers the PIN dialog.
    await page.locator(sel.pin.input).waitFor({ state: 'visible', timeout: 30_000 });
    await answerPinPrompt(page, TEST_PIN);

    const approved = await approveCall;
    expect(approved.isError).toBe(false);
    expect(approved.text).toMatch(/success/i);
  });
});
