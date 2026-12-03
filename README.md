# SpendGuard Markets

A parimutuel YES/NO prediction market on Solana where **every agent bettor is bound by an owner-set daily spend cap, enforced by the program itself**.

Built for the Solana Perps and Prediction Markets Hackathon. **Devnet only. Test SOL. Not audited.**

## The problem

An AI agent that trades on prediction markets holds a key. If the agent is buggy or hijacked, nothing on-chain stops it from betting everything. Off-chain limits live in the agent's own code, which is the thing you do not trust.

## What it does

- **Guard**: the owner creates a per-agent Guard account (PDA) with a daily cap in lamports. Both the owner and the agent sign to create it, so nobody can create a guard for a key they do not control.
- **Bet**: every bet goes through the guard. The program checks the guard is not revoked and that `spent in the current 24h window + amount <= cap`. If not, the transaction fails with `CapExceeded` (6) or `GuardRevoked` (5). The window resets 24h after it started.
- **Owner control**: the owner can lower the cap or revoke the agent at any time (`SetGuard`).
- **Market**: anyone creates a market (question up to 96 bytes, close time, a resolver key). Stakes are native SOL held by the market account.
- **Settle**: after close the resolver key sets YES or NO. Winners claim `stake * pool / winning side total` (integer math, never pays out more than the pool). If nobody backed the winning side the market is void and stakes are refunded. A position can be claimed once.

Program ID (devnet): `Fb9GippKAasnejwHw1rL4XDKTGweRJijGGeHzT67amkJ`
Explorer: https://explorer.solana.com/address/Fb9GippKAasnejwHw1rL4XDKTGweRJijGGeHzT67amkJ?cluster=devnet

Instructions: `0 InitGuard`, `1 SetGuard`, `2 CreateMarket`, `3 Bet`, `4 Resolve`, `5 Claim`. Error codes 1 to 17 are listed in `src/lib.rs`.

## Verified behavior

Local tests (`tests-crate`, litesvm, 8 tests): happy path, exact pro-rata split and solvency, daily cap and 24h reset, lower cap and revoke, market rules, void refund, cannot claim another's position, guard needs the agent's co-signature.

Live devnet run (`demo/demo.mjs`, output in `demo/demo-run.log`, every OK line has an explorer link): cap 0.05 SOL, bet 0.03 OK, second bet 0.03 rejected (`CapExceeded`), bet 0.02 OK, revoked agent rejected (`GuardRevoked`), resolve before close rejected (`MarketOpen`), resolve YES, winner claims 0.09 SOL, second claim rejected (`AlreadyClaimed`).

## Honest limits

- Devnet and test SOL only. No mainnet deployment. **Not audited.**
- The oracle is a **resolver key chosen at market creation**. It is trusted. There is no dispute process and no decentralized oracle.
- Parimutuel pool, no order book, no perps. Native SOL only (no SPL tokens).
- The cap limits what an agent can bet per day. It does not judge whether a bet is a good one.
- No fees, no admin, no upgrade freeze: the program stays upgradeable by its deployer key on devnet.

## Build and test

```
cargo build-sbf                      # produces target/deploy/spendguard_markets.so
cd tests-crate && cargo test         # litesvm tests
cd demo && npm i && node demo.mjs    # needs a funded devnet keypair (PAYER=path.json)
```
