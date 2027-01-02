# Rich list (`getrichlist`)

Code: `rpc/src/richlist.rs` (the numbers), `rpc/src/handlers/richlist.rs` (the command). Tests:
`tests/src/integration/rpc_richlist_test.rs`, `tests/src/repo/test_richlist.py`.

`xepay getrichlist [limit]` lists the accounts with the most coins, largest first, and shows for each
one where its coins came from: mined, received from others, or the genesis allocation.

**It only reads.** It changes no block, no rule and no hash, and it needs no activation height. It
does not need `-addrindex`.

## What is listed

Every account whose coins (spendable plus immature rewards) are more than zero. Accounts with equal
coins are ordered by address. `limit` is 1 to 500 (default 100). The pseudo-account `GENESIS` is
listed like any other; its `nonce` field is not a transaction counter but the height of the chain, which the node keeps there.

`total` is the spendable coins plus the immature ones at the tip. A block reward is immature until
`coinbase_maturity` (100) blocks have passed. The node settles a matured reward into the balance only
when the account is next touched, so the list decides by height, as `getbalance` does:

```text
spendable = account.balance + sum( r  for (h, r) in account.immature_rewards  if tip >= h + maturity )
immature  =                   sum( r  for (h, r) in account.immature_rewards  if tip <  h + maturity )
total     = spendable + immature                      # saturating; never left out of the list
```

## Where the coins came from

For every listed address the node adds the chain up once, block by block:

```text
mined       = sum of block.reward     over the blocks the address mined
                                      (subsidy - uncle rewards + fees: what the block credited)
uncle       = sum of subsidy / 32     over the uncles of that address that a block included
received    = sum of tx.amount        over the transactions sent to the address
sent        = sum of tx.amount + fee  over the transactions the address signed
genesis     = reward of block 0       for the account GENESIS, 0 for every other address

expected    = genesis + mined + uncle + received - sent
unexplained = (balance + immature) - expected
consistent  = (unexplained == 0)
```

The rules create coins in exactly two ways: the subsidy of a block (`docs/CONSENSUS.md`) and the
genesis allocation. Everything else only moves coins, and a fee leaves the sender and arrives in
`block.reward` of the miner. So for every account that the rules produced, `unexplained` is **0**.
A value other than 0 would mean that the state and the blocks disagree, which is a reason to run
`verifychain` and to look at the node's `debug.log`.

Derived numbers (whole-number arithmetic, two decimals, so every machine gives the same text):

```text
share_of_supply_percent  = 100 * (balance + immature) / circulating_supply
mined_percent_of_inflow  = 100 * (mined + uncle) / (mined + uncle + received)
share_of_blocks_percent  = 100 * blocks_mined / (number of blocks after genesis)
profile = genesis    if genesis > 0
          miner      if (mined + uncle) * 10 >= inflow * 9        # 90 % or more was mined
          receiver   if (mined + uncle) * 10 <  inflow            # less than 10 % was mined
          mixed      otherwise
```

`first_height` is the first block that mentions the address (as miner, uncle miner, sender or
receiver). `top10_share_of_supply_percent` and `listed_share_of_supply_percent` use the listed rows.

## What it does not say

- **It is not a verdict on fairness.** The chain knows how coins moved, not why. An address with the
  profile `miner` earned its coins by proof of work. An address with the profile `receiver` got them
  from others: that can be a purchase, a payment, an exchange, or a transfer between two addresses
  of one owner. Follow the coins with `getaddresstxs` (`docs/ADDRESS_INDEX.md`) and judge the source.
- **One owner can hold many addresses**, and one address (an exchange, a pool) can hold the coins of
  many owners. The list is per address, not per person.
- **A mining pool** shows as `miner` even when it pays out to thousands of members: the reward is
  credited to the address in the block.
- The numbers are those of the node that answers. They are exact for the chain that node holds.

## Cost

One pass over the chain in memory plus one read of the state database, under the read lock of the
chain, so blocks and transactions wait for it. The last answer is kept and reused until the tip of
the chain changes or another `limit` is asked. The command needs the RPC login, like every command.
