import { test, expect } from '../helpers/l2/fixtures';
import { sel } from '../helpers/selectors';
import { openL2, l2Balance, BURN_MICRO } from '../helpers/l2/ui';
import { checkpointsCaughtUp, indexerEpoch, mine, until } from '../helpers/l2/swarm';

test('test_claim_ui_auto_claims_burn_less_fee_and_lists_activity', async ({ appPage: page }) => {
    // The proof, epoch and checkpoint catch-up and settlement can each take minutes on a busy runner.
    test.setTimeout(720_000);
    await openL2(page);
    const before = await l2Balance(page);
    const rowsBefore = await page.locator(sel.l2.historyRow).count();
    await expect
        .poll(
            async () => {
                // The button enables once the burn proof is written; an auto-claim can beat us to it.
                if (
                    (await page
                        .locator(sel.l2.claim)
                        .isEnabled()
                        .catch(() => false)) ||
                    (await l2Balance(page)) > before
                )
                    return true;
                await mine(5);
                return false;
            },
            { timeout: 180_000, intervals: [2000] }
        )
        .toBe(true);
    // The L2 takes the claim once its epoch is past the burn's, which is at most one past the
    // indexer's: it trails the L1 by fewer blocks than an epoch holds. Then the claim's price
    // read needs the checkpoints to catch up to it.
    const target = (await indexerEpoch()) + 2;
    await until('L2 epoch past the burn', async () => {
        if ((await indexerEpoch()) >= target) return true;
        await mine(5);
    });
    await checkpointsCaughtUp();
    // No click and no PIN: the app claims the burn on its next poll. A block per poll gives an
    // attempt the checkpoints were still behind for a new height to retry at, without racing
    // the L1 ahead of them again.
    await expect
        .poll(
            async () => {
                if ((await l2Balance(page)) > before) return true;
                await mine(1);
                return false;
            },
            { timeout: 300_000, intervals: [30_000] }
        )
        .toBe(true);
    const credited = (await l2Balance(page)) - before;
    expect(credited).toBeGreaterThan(0);
    expect(credited).toBeLessThanOrEqual(BURN_MICRO);
    await expect.poll(() => page.locator(sel.l2.historyRow).count(), { timeout: 120_000 }).toBeGreaterThan(rowsBefore);
    await expect(page.locator(sel.l2.historyRow).first()).toContainText('+');
});
