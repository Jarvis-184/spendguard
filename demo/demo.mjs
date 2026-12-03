// SpendGuard Markets devnet demo: guard cap enforced on-chain for agent bettors.
import { Connection, Keypair, PublicKey, SystemProgram, Transaction, TransactionInstruction, sendAndConfirmTransaction, LAMPORTS_PER_SOL } from '@solana/web3.js'
import fs from 'node:fs'

const PROGRAM = new PublicKey(process.env.PROGRAM_ID || 'Fb9GippKAasnejwHw1rL4XDKTGweRJijGGeHzT67amkJ')
const conn = new Connection(process.env.RPC || 'https://api.devnet.solana.com', 'confirmed')
const payer = Keypair.fromSecretKey(Uint8Array.from(JSON.parse(fs.readFileSync(process.env.PAYER || '../deployer.json', 'utf8'))))
const SYS = SystemProgram.programId
const u64 = (n) => { const b = Buffer.alloc(8); b.writeBigUInt64LE(BigInt(n)); return b }
const i64 = (n) => { const b = Buffer.alloc(8); b.writeBigInt64LE(BigInt(n)); return b }
const pda = (...s) => PublicKey.findProgramAddressSync(s, PROGRAM)[0]
const guardOf = (agent) => pda(Buffer.from('guard'), agent.toBuffer())
const marketOf = (creator, id) => pda(Buffer.from('market'), creator.toBuffer(), u64(id))
const posOf = (m, b) => pda(Buffer.from('pos'), m.toBuffer(), b.toBuffer())
const k = (pubkey, isSigner, isWritable) => ({ pubkey, isSigner, isWritable })
const ix = (data, keys) => new TransactionInstruction({ programId: PROGRAM, data: Buffer.from(data), keys })
const ERR = { 3: 'NotSigner', 4: 'Unauthorized', 5: 'GuardRevoked', 6: 'CapExceeded', 7: 'MarketClosed', 8: 'MarketOpen', 11: 'AlreadyClaimed', 12: 'ZeroAmount' }
const link = (sig) => `https://explorer.solana.com/tx/${sig}?cluster=devnet`
const sol = (l) => (l / LAMPORTS_PER_SOL).toFixed(4)

async function send(label, signers, ...ixs) {
  const tx = new Transaction().add(...ixs)
  const sig = await sendAndConfirmTransaction(conn, tx, signers, { commitment: 'confirmed' })
  console.log(`OK    ${label}\n      ${link(sig)}`)
  return sig
}
async function expectFail(label, signers, ...ixs) {
  try {
    await sendAndConfirmTransaction(conn, new Transaction().add(...ixs), signers, { commitment: 'confirmed' })
    console.log(`UNEXPECTED SUCCESS: ${label}`); process.exitCode = 1
  } catch (e) {
    const m = /custom program error: 0x([0-9a-f]+)/i.exec(String(e.message) + (e.logs || []).join(' '))
    const code = m ? parseInt(m[1], 16) : null
    console.log(`REJECTED ${label}: on-chain error ${code} (${ERR[code] || 'unknown'})`)
  }
}
const fund = (to, sol) => SystemProgram.transfer({ fromPubkey: payer.publicKey, toPubkey: to, lamports: Math.round(sol * LAMPORTS_PER_SOL) })

const owner = Keypair.generate(), agentA = Keypair.generate(), agentB = Keypair.generate()
const id = Date.now()
const market = marketOf(owner.publicKey, id)
console.log('program', PROGRAM.toBase58(), '\nowner', owner.publicKey.toBase58(), '\nagent A', agentA.publicKey.toBase58(), '\nagent B', agentB.publicKey.toBase58(), '\nmarket', market.toBase58())

await send('fund owner + agents with devnet SOL', [payer], fund(owner.publicKey, 0.3), fund(agentA.publicKey, 0.2), fund(agentB.publicKey, 0.2))

// 1. owner sets a daily cap per agent (owner and agent must both sign)
const CAP = 0.05 * LAMPORTS_PER_SOL
for (const a of [agentA, agentB]) {
  await send(`owner sets daily cap ${sol(CAP)} SOL for agent ${a.publicKey.toBase58().slice(0, 6)}`, [owner, a],
    ix([0, ...u64(CAP)], [k(owner.publicKey, true, true), k(a.publicKey, true, false), k(guardOf(a.publicKey), false, true), k(SYS, false, false)]))
}
// 2. create market (resolver = owner), closes in 45 s
const close = Math.floor(Date.now() / 1000) + 45
const q = Buffer.from('Will SOL close above $150 on the demo date?')
await send('create market', [owner],
  ix([2, ...u64(id), ...i64(close), ...owner.publicKey.toBytes(), q.length, ...q], [k(owner.publicKey, true, true), k(market, false, true), k(SYS, false, false)]))

const bet = (a, side, lamports) => ix([3, side, ...u64(lamports)],
  [k(a.publicKey, true, true), k(guardOf(a.publicKey), false, true), k(market, false, true), k(posOf(market, a.publicKey), false, true), k(SYS, false, false)])
// 3. agent A bets YES within cap, then tries to exceed it
await send('agent A bets 0.03 SOL on YES (cap 0.05)', [agentA], bet(agentA, 1, 0.03 * LAMPORTS_PER_SOL))
await expectFail('agent A bets another 0.03 SOL (0.06 > cap 0.05)', [agentA], bet(agentA, 1, 0.03 * LAMPORTS_PER_SOL))
await send('agent A bets 0.02 SOL more (total 0.05 = cap)', [agentA], bet(agentA, 1, 0.02 * LAMPORTS_PER_SOL))
await send('agent B bets 0.04 SOL on NO', [agentB], bet(agentB, 0, 0.04 * LAMPORTS_PER_SOL))
// 4. owner lowers cap to 0 and revokes agent B: its next bet fails
await send('owner revokes agent B', [owner], ix([1, ...u64(0), 1], [k(owner.publicKey, true, false), k(guardOf(agentB.publicKey), false, true)]))
await expectFail('revoked agent B bets 0.001 SOL', [agentB], bet(agentB, 0, 0.001 * LAMPORTS_PER_SOL))

// 5. resolve after close, claim
const resolve = (o) => ix([4, o], [k(owner.publicKey, true, false), k(market, false, true)])
await expectFail('resolve before the market closes', [owner], resolve(1))
const wait = close - Math.floor(Date.now() / 1000) + 3
if (wait > 0) { console.log(`waiting ${wait}s for close...`); await new Promise((r) => setTimeout(r, wait * 1000)) }
await send('resolver resolves market: YES', [owner], resolve(1))
const before = await conn.getBalance(agentA.publicKey)
await send('agent A claims', [agentA], ix([5], [k(agentA.publicKey, true, true), k(market, false, true), k(posOf(market, agentA.publicKey), false, true)]))
const after = await conn.getBalance(agentA.publicKey)
console.log(`agent A balance change on claim: +${sol(after - before)} SOL (staked 0.0500, pool 0.0900, only YES side wins)`)
await expectFail('agent A claims twice', [agentA], ix([5], [k(agentA.publicKey, true, true), k(market, false, true), k(posOf(market, agentA.publicKey), false, true)]))
