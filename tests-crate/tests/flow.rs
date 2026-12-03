use litesvm::LiteSVM;
use solana_clock::Clock;
use solana_instruction::{AccountMeta, Instruction};
use solana_keypair::Keypair;
use solana_pubkey::Pubkey;
use solana_signer::Signer;
use solana_transaction::Transaction;

const SOL: u64 = 1_000_000_000;
const DAY: i64 = 86_400;

fn pid() -> Pubkey {
    Pubkey::new_from_array([7u8; 32])
}
fn sys() -> Pubkey {
    Pubkey::default()
}
fn guard_pda(agent: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[b"guard", agent.as_ref()], &pid()).0
}
fn market_pda(creator: &Pubkey, id: u64) -> Pubkey {
    Pubkey::find_program_address(&[b"market", creator.as_ref(), &id.to_le_bytes()], &pid()).0
}
fn pos_pda(market: &Pubkey, b: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[b"pos", market.as_ref(), b.as_ref()], &pid()).0
}

struct Env {
    svm: LiteSVM,
}
impl Env {
    fn new() -> Self {
        let mut svm = LiteSVM::new();
        svm.add_program_from_file(pid(), "../target/deploy/spendguard_markets.so").unwrap();
        svm.set_sysvar::<Clock>(&Clock { unix_timestamp: 1_000_000, ..Clock::default() });
        Env { svm }
    }
    fn now(&self) -> i64 {
        self.svm.get_sysvar::<Clock>().unix_timestamp
    }
    fn warp(&mut self, t: i64) {
        let mut c = self.svm.get_sysvar::<Clock>();
        c.unix_timestamp = t;
        self.svm.set_sysvar::<Clock>(&c);
        self.svm.expire_blockhash();
    }
    fn funded(&mut self, sol: u64) -> Keypair {
        let k = Keypair::new();
        self.svm.airdrop(&k.pubkey(), sol * SOL).unwrap();
        k
    }
    fn send(&mut self, signer: &Keypair, ix: Instruction) -> Result<(), String> {
        self.send2(signer, &[], ix)
    }
    fn send2(&mut self, signer: &Keypair, extra: &[&Keypair], ix: Instruction) -> Result<(), String> {
        self.svm.expire_blockhash();
        let mut all: Vec<&Keypair> = vec![signer];
        all.extend(extra);
        let tx = Transaction::new_signed_with_payer(&[ix], Some(&signer.pubkey()), &all, self.svm.latest_blockhash());
        self.svm.send_transaction(tx).map(|_| ()).map_err(|e| format!("{:?}", e.err))
    }
}

fn ix_init_guard(owner: &Pubkey, agent: &Pubkey, cap: u64) -> Instruction {
    let mut d = vec![0u8];
    d.extend(cap.to_le_bytes());
    Instruction::new_with_bytes(pid(), &d, vec![
        AccountMeta::new(*owner, true),
        AccountMeta::new_readonly(*agent, true),
        AccountMeta::new(guard_pda(agent), false),
        AccountMeta::new_readonly(sys(), false),
    ])
}
fn ix_set_guard(owner: &Pubkey, agent: &Pubkey, cap: u64, revoked: bool) -> Instruction {
    let mut d = vec![1u8];
    d.extend(cap.to_le_bytes());
    d.push(revoked as u8);
    Instruction::new_with_bytes(pid(), &d, vec![
        AccountMeta::new_readonly(*owner, true),
        AccountMeta::new(guard_pda(agent), false),
    ])
}
fn ix_create_market(creator: &Pubkey, id: u64, close_ts: i64, resolver: &Pubkey, q: &str) -> Instruction {
    let mut d = vec![2u8];
    d.extend(id.to_le_bytes());
    d.extend(close_ts.to_le_bytes());
    d.extend(resolver.as_ref());
    d.push(q.len() as u8);
    d.extend(q.as_bytes());
    Instruction::new_with_bytes(pid(), &d, vec![
        AccountMeta::new(*creator, true),
        AccountMeta::new(market_pda(creator, id), false),
        AccountMeta::new_readonly(sys(), false),
    ])
}
fn ix_bet(agent: &Pubkey, market: &Pubkey, side: u8, amount: u64) -> Instruction {
    let mut d = vec![3u8, side];
    d.extend(amount.to_le_bytes());
    Instruction::new_with_bytes(pid(), &d, vec![
        AccountMeta::new(*agent, true),
        AccountMeta::new(guard_pda(agent), false),
        AccountMeta::new(*market, false),
        AccountMeta::new(pos_pda(market, agent), false),
        AccountMeta::new_readonly(sys(), false),
    ])
}
fn ix_resolve(resolver: &Pubkey, market: &Pubkey, outcome: u8) -> Instruction {
    Instruction::new_with_bytes(pid(), &[4u8, outcome], vec![
        AccountMeta::new_readonly(*resolver, true),
        AccountMeta::new(*market, false),
    ])
}
fn ix_claim(b: &Pubkey, market: &Pubkey) -> Instruction {
    Instruction::new_with_bytes(pid(), &[5u8], vec![
        AccountMeta::new(*b, true),
        AccountMeta::new(*market, false),
        AccountMeta::new(pos_pda(market, b), false),
    ])
}

/// Sets up owner, resolver, two agents with caps, one market. Returns (env, owner, resolver, a, b, market).
fn setup(cap: u64) -> (Env, Keypair, Keypair, Keypair, Keypair, Pubkey) {
    let mut e = Env::new();
    let owner = e.funded(10);
    let resolver = e.funded(1);
    let a = e.funded(10);
    let b = e.funded(10);
    e.send2(&owner, &[&a], ix_init_guard(&owner.pubkey(), &a.pubkey(), cap)).unwrap();
    e.send2(&owner, &[&b], ix_init_guard(&owner.pubkey(), &b.pubkey(), cap)).unwrap();
    let close = e.now() + 3 * DAY;
    e.send(&owner, ix_create_market(&owner.pubkey(), 1, close, &resolver.pubkey(), "Will SOL close above 200 on Dec 8?")).unwrap();
    let m = market_pda(&owner.pubkey(), 1);
    (e, owner, resolver, a, b, m)
}

#[test]
fn happy_path_winner_takes_pool() {
    let (mut e, _o, r, a, b, m) = setup(2 * SOL);
    let a0 = e.svm.get_balance(&a.pubkey()).unwrap();
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, SOL / 2)).unwrap(); // YES 0.5
    e.send(&b, ix_bet(&b.pubkey(), &m, 0, SOL)).unwrap(); // NO 1.0
    let close = e.now() + 3 * DAY;
    e.warp(close + 1);
    e.send(&r, ix_resolve(&r.pubkey(), &m, 1)).unwrap(); // YES wins
    let a_before = e.svm.get_balance(&a.pubkey()).unwrap();
    e.send(&a, ix_claim(&a.pubkey(), &m)).unwrap();
    let a_after = e.svm.get_balance(&a.pubkey()).unwrap();
    // sole YES backer gets whole pool 1.5 SOL (minus tx fee 5000)
    assert!(a_after + 10_000 >= a_before + 3 * SOL / 2, "payout wrong: {} -> {}", a_before, a_after);
    assert!(a_after <= a_before + 3 * SOL / 2);
    // loser cannot claim
    assert!(e.send(&b, ix_claim(&b.pubkey(), &m)).unwrap_err().contains("Custom(16)"));
    // double claim blocked
    assert!(e.send(&a, ix_claim(&a.pubkey(), &m)).unwrap_err().contains("Custom(11)"));
    let _ = a0;
}

#[test]
fn pro_rata_split_is_exact_and_solvent() {
    let (mut e, o, r, a, b, m) = setup(5 * SOL);
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, SOL)).unwrap(); // YES 1
    e.send(&b, ix_bet(&b.pubkey(), &m, 1, 3 * SOL)).unwrap(); // YES 3
    e.send(&o, ix_init_guard(&o.pubkey(), &o.pubkey(), 5 * SOL)).unwrap();
    // (owner==agent here, single signer)
    e.send(&o, ix_bet(&o.pubkey(), &m, 0, SOL)).unwrap(); // NO 1
    let close = e.now() + 3 * DAY;
    e.warp(close + 1);
    e.send(&r, ix_resolve(&r.pubkey(), &m, 1)).unwrap();
    let pool = 5 * SOL;
    let before_m = e.svm.get_balance(&m).unwrap();
    let (a0, b0) = (e.svm.get_balance(&a.pubkey()).unwrap(), e.svm.get_balance(&b.pubkey()).unwrap());
    e.send(&a, ix_claim(&a.pubkey(), &m)).unwrap();
    e.send(&b, ix_claim(&b.pubkey(), &m)).unwrap();
    let (a1, b1) = (e.svm.get_balance(&a.pubkey()).unwrap(), e.svm.get_balance(&b.pubkey()).unwrap());
    assert_eq!(a1 + 5000 - a0, pool / 4); // 1/4 of 5 SOL
    assert_eq!(b1 + 5000 - b0, pool * 3 / 4);
    // market keeps at least its rent-exempt balance
    let after_m = e.svm.get_balance(&m).unwrap();
    assert_eq!(before_m - after_m, pool);
    assert!(after_m > 0);
}

#[test]
fn daily_cap_blocks_then_resets_after_24h() {
    let (mut e, _o, _r, a, _b, m) = setup(SOL);
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, 600_000_000)).unwrap();
    let err = e.send(&a, ix_bet(&a.pubkey(), &m, 1, 500_000_000)).unwrap_err();
    assert!(err.contains("Custom(6)"), "{}", err); // CapExceeded
    // still allowed within remaining cap
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, 400_000_000)).unwrap();
    // exactly at cap now: any more fails
    assert!(e.send(&a, ix_bet(&a.pubkey(), &m, 0, 1)).unwrap_err().contains("Custom(6)"));
    // next day window resets
    let t = e.now() + DAY + 1;
    e.warp(t);
    e.send(&a, ix_bet(&a.pubkey(), &m, 0, 700_000_000)).unwrap();
}

#[test]
fn owner_can_lower_cap_and_revoke_agent() {
    let (mut e, o, _r, a, _b, m) = setup(SOL);
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, 100_000_000)).unwrap();
    // agent cannot change own guard
    assert!(e.send(&a, ix_set_guard(&a.pubkey(), &a.pubkey(), 100 * SOL, false)).unwrap_err().contains("Custom(4)"));
    // owner revokes
    e.send(&o, ix_set_guard(&o.pubkey(), &a.pubkey(), SOL, true)).unwrap();
    assert!(e.send(&a, ix_bet(&a.pubkey(), &m, 1, 1)).unwrap_err().contains("Custom(5)"));
    // owner un-revokes with a lower cap: spent 0.1 already, cap 0.2 leaves 0.1
    e.send(&o, ix_set_guard(&o.pubkey(), &a.pubkey(), 200_000_000, false)).unwrap();
    assert!(e.send(&a, ix_bet(&a.pubkey(), &m, 1, 150_000_000)).unwrap_err().contains("Custom(6)"));
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, 100_000_000)).unwrap();
}

#[test]
fn market_rules() {
    let (mut e, o, r, a, b, m) = setup(5 * SOL);
    // claim before resolve
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, SOL)).unwrap();
    assert!(e.send(&a, ix_claim(&a.pubkey(), &m)).unwrap_err().contains("Custom(10)"));
    // resolve too early
    assert!(e.send(&r, ix_resolve(&r.pubkey(), &m, 1)).unwrap_err().contains("Custom(8)"));
    // zero amount, bad side
    assert!(e.send(&a, ix_bet(&a.pubkey(), &m, 1, 0)).unwrap_err().contains("Custom(12)"));
    assert!(e.send(&a, ix_bet(&a.pubkey(), &m, 2, 1)).unwrap_err().contains("Custom(13)"));
    let close = e.now() + 3 * DAY;
    e.warp(close + 1);
    // bet after close
    assert!(e.send(&b, ix_bet(&b.pubkey(), &m, 0, SOL)).unwrap_err().contains("Custom(7)"));
    // wrong resolver
    assert!(e.send(&o, ix_resolve(&o.pubkey(), &m, 1)).unwrap_err().contains("Custom(4)"));
    e.send(&r, ix_resolve(&r.pubkey(), &m, 1)).unwrap();
    // resolve twice
    assert!(e.send(&r, ix_resolve(&r.pubkey(), &m, 0)).unwrap_err().contains("Custom(9)"));
}

#[test]
fn void_market_refunds_when_winning_side_empty() {
    let (mut e, _o, r, a, _b, m) = setup(5 * SOL);
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, SOL)).unwrap(); // only YES backed
    let close = e.now() + 3 * DAY;
    e.warp(close + 1);
    e.send(&r, ix_resolve(&r.pubkey(), &m, 0)).unwrap(); // NO wins but nobody on NO
    let a0 = e.svm.get_balance(&a.pubkey()).unwrap();
    e.send(&a, ix_claim(&a.pubkey(), &m)).unwrap();
    let a1 = e.svm.get_balance(&a.pubkey()).unwrap();
    assert_eq!(a1 + 5000 - a0, SOL);
}

#[test]
fn cannot_claim_someone_elses_position() {
    let (mut e, _o, r, a, b, m) = setup(5 * SOL);
    e.send(&a, ix_bet(&a.pubkey(), &m, 1, SOL)).unwrap();
    e.send(&b, ix_bet(&b.pubkey(), &m, 0, SOL)).unwrap();
    let close = e.now() + 3 * DAY;
    e.warp(close + 1);
    e.send(&r, ix_resolve(&r.pubkey(), &m, 1)).unwrap();
    // b tries to pass a's position PDA
    let mut ix = ix_claim(&b.pubkey(), &m);
    ix.accounts[2] = AccountMeta::new(pos_pda(&m, &a.pubkey()), false);
    assert!(e.send(&b, ix).unwrap_err().contains("Custom(2)"));
}

#[test]
fn guard_needs_agent_cosignature() {
    let mut e = Env::new();
    let owner = e.funded(5);
    let agent = Keypair::new();
    // owner alone cannot create a guard for an agent key it does not control
    let mut ix = ix_init_guard(&owner.pubkey(), &agent.pubkey(), SOL);
    ix.accounts[1] = AccountMeta::new_readonly(agent.pubkey(), false);
    assert!(e.send(&owner, ix).unwrap_err().contains("Custom(3)"));
}
