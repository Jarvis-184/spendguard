//! SpendGuard Markets: a parimutuel YES/NO prediction market on Solana where every
//! agent bettor is bound by an owner-set daily spend cap, enforced by the program.
//! Devnet demo. Stakes are native SOL. The resolver is a key chosen at market creation.
use solana_program::{
    account_info::{next_account_info, AccountInfo},
    clock::Clock,
    entrypoint,
    entrypoint::ProgramResult,
    msg,
    program::{invoke, invoke_signed},
    program_error::ProgramError,
    pubkey::Pubkey,
    rent::Rent,

    sysvar::Sysvar,
};

entrypoint!(process);

pub const GUARD_SEED: &[u8] = b"guard";
pub const MARKET_SEED: &[u8] = b"market";
pub const POS_SEED: &[u8] = b"pos";
pub const DAY: i64 = 86_400;
pub const Q_MAX: usize = 96;

// Errors (custom codes)
#[repr(u32)]
pub enum Err {
    BadInstruction = 1,
    BadAccount = 2,
    NotSigner = 3,
    Unauthorized = 4,
    GuardRevoked = 5,
    CapExceeded = 6,
    MarketClosed = 7,
    MarketOpen = 8,
    AlreadyResolved = 9,
    NotResolved = 10,
    AlreadyClaimed = 11,
    ZeroAmount = 12,
    BadSide = 13,
    Overflow = 14,
    QuestionTooLong = 15,
    NoPayout = 16,
    AlreadyInit = 17,
}
fn e(x: Err) -> ProgramError {
    ProgramError::Custom(x as u32)
}

// ---- Guard: [0..32 owner][32..64 agent][64..72 cap][72..80 window_start][80..88 spent][88 revoked]
pub const GUARD_LEN: usize = 89;
// ---- Market: creator32 resolver32 id8 close_ts8 yes8 no8 resolved1 outcome1 qlen1 question96
pub const MARKET_LEN: usize = 32 + 32 + 8 + 8 + 8 + 8 + 1 + 1 + 1 + Q_MAX;
// ---- Position: market32 bettor32 yes8 no8 claimed1
pub const POS_LEN: usize = 32 + 32 + 8 + 8 + 1;

fn rd_u64(d: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}
fn rd_i64(d: &[u8], o: usize) -> i64 {
    i64::from_le_bytes(d[o..o + 8].try_into().unwrap())
}
fn wr_u64(d: &mut [u8], o: usize, v: u64) {
    d[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn wr_i64(d: &mut [u8], o: usize, v: i64) {
    d[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn guard_pda(program: &Pubkey, agent: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[GUARD_SEED, agent.as_ref()], program)
}
pub fn market_pda(program: &Pubkey, creator: &Pubkey, id: u64) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[MARKET_SEED, creator.as_ref(), &id.to_le_bytes()], program)
}
pub fn pos_pda(program: &Pubkey, market: &Pubkey, bettor: &Pubkey) -> (Pubkey, u8) {
    Pubkey::find_program_address(&[POS_SEED, market.as_ref(), bettor.as_ref()], program)
}

fn create_pda<'a>(
    payer: &AccountInfo<'a>,
    pda: &AccountInfo<'a>,
    system: &AccountInfo<'a>,
    program: &Pubkey,
    space: usize,
    seeds: &[&[u8]],
) -> ProgramResult {
    if pda.lamports() > 0 || !pda.data_is_empty() {
        return Err(e(Err::AlreadyInit));
    }
    let lamports = Rent::get()?.minimum_balance(space);
    invoke_signed(
        &solana_system_interface::instruction::create_account(payer.key, pda.key, lamports, space as u64, program),
        &[payer.clone(), pda.clone(), system.clone()],
        &[seeds],
    )
}

pub fn process(program: &Pubkey, accounts: &[AccountInfo], data: &[u8]) -> ProgramResult {
    let (tag, rest) = data.split_first().ok_or(e(Err::BadInstruction))?;
    match tag {
        0 => init_guard(program, accounts, rest),
        1 => set_guard(program, accounts, rest),
        2 => create_market(program, accounts, rest),
        3 => bet(program, accounts, rest),
        4 => resolve(program, accounts, rest),
        5 => claim(program, accounts, rest),
        _ => Err(e(Err::BadInstruction)),
    }
}

/// 0 InitGuard { cap: u64 } accounts: owner(s,w), agent(s), guard(w), system
/// Both owner and agent must sign, so nobody can pre-create or grief a guard for someone else's agent key.
fn init_guard(program: &Pubkey, accs: &[AccountInfo], d: &[u8]) -> ProgramResult {
    if d.len() != 8 {
        return Err(e(Err::BadInstruction));
    }
    let it = &mut accs.iter();
    let owner = next_account_info(it)?;
    let agent = next_account_info(it)?;
    let guard = next_account_info(it)?;
    let system = next_account_info(it)?;
    if !owner.is_signer || !agent.is_signer {
        return Err(e(Err::NotSigner));
    }
    let (pda, bump) = guard_pda(program, agent.key);
    if pda != *guard.key {
        return Err(e(Err::BadAccount));
    }
    create_pda(owner, guard, system, program, GUARD_LEN, &[GUARD_SEED, agent.key.as_ref(), &[bump]])?;
    let mut g = guard.try_borrow_mut_data()?;
    g[0..32].copy_from_slice(owner.key.as_ref());
    g[32..64].copy_from_slice(agent.key.as_ref());
    g[64..72].copy_from_slice(&d[0..8]);
    wr_i64(&mut g, 72, 0);
    wr_u64(&mut g, 80, 0);
    g[88] = 0;
    msg!("guard set cap={}", rd_u64(&g, 64));
    Ok(())
}

/// 1 SetGuard { cap: u64, revoked: u8 } accounts: owner(s), guard(w)
fn set_guard(program: &Pubkey, accs: &[AccountInfo], d: &[u8]) -> ProgramResult {
    if d.len() != 9 {
        return Err(e(Err::BadInstruction));
    }
    let it = &mut accs.iter();
    let owner = next_account_info(it)?;
    let guard = next_account_info(it)?;
    if !owner.is_signer {
        return Err(e(Err::NotSigner));
    }
    if guard.owner != program {
        return Err(e(Err::BadAccount));
    }
    let mut g = guard.try_borrow_mut_data()?;
    if g.len() != GUARD_LEN || g[0..32] != *owner.key.as_ref() {
        return Err(e(Err::Unauthorized));
    }
    g[64..72].copy_from_slice(&d[0..8]);
    g[88] = if d[8] != 0 { 1 } else { 0 };
    Ok(())
}

/// 2 CreateMarket { id u64, close_ts i64, resolver 32, qlen u8, question } accounts: creator(s,w), market(w), system
fn create_market(program: &Pubkey, accs: &[AccountInfo], d: &[u8]) -> ProgramResult {
    if d.len() < 8 + 8 + 32 + 1 {
        return Err(e(Err::BadInstruction));
    }
    let id = rd_u64(d, 0);
    let close_ts = rd_i64(d, 8);
    let resolver = &d[16..48];
    let qlen = d[48] as usize;
    if qlen > Q_MAX {
        return Err(e(Err::QuestionTooLong));
    }
    if d.len() != 49 + qlen {
        return Err(e(Err::BadInstruction));
    }
    let it = &mut accs.iter();
    let creator = next_account_info(it)?;
    let market = next_account_info(it)?;
    let system = next_account_info(it)?;
    if !creator.is_signer {
        return Err(e(Err::NotSigner));
    }
    let now = Clock::get()?.unix_timestamp;
    if close_ts <= now {
        return Err(e(Err::MarketClosed));
    }
    let (pda, bump) = market_pda(program, creator.key, id);
    if pda != *market.key {
        return Err(e(Err::BadAccount));
    }
    create_pda(
        creator,
        market,
        system,
        program,
        MARKET_LEN,
        &[MARKET_SEED, creator.key.as_ref(), &id.to_le_bytes(), &[bump]],
    )?;
    let mut m = market.try_borrow_mut_data()?;
    m[0..32].copy_from_slice(creator.key.as_ref());
    m[32..64].copy_from_slice(resolver);
    wr_u64(&mut m, 64, id);
    wr_i64(&mut m, 72, close_ts);
    // yes @80, no @88 = 0
    m[96] = 0; // resolved
    m[97] = 0; // outcome
    m[98] = qlen as u8;
    m[99..99 + qlen].copy_from_slice(&d[49..49 + qlen]);
    Ok(())
}

/// 3 Bet { side u8 (1 yes, 0 no), amount u64 }
/// accounts: agent(s,w), guard(w), market(w), position(w), system
fn bet(program: &Pubkey, accs: &[AccountInfo], d: &[u8]) -> ProgramResult {
    if d.len() != 9 {
        return Err(e(Err::BadInstruction));
    }
    let side = d[0];
    let amount = rd_u64(d, 1);
    if side > 1 {
        return Err(e(Err::BadSide));
    }
    if amount == 0 {
        return Err(e(Err::ZeroAmount));
    }
    let it = &mut accs.iter();
    let agent = next_account_info(it)?;
    let guard = next_account_info(it)?;
    let market = next_account_info(it)?;
    let pos = next_account_info(it)?;
    let system = next_account_info(it)?;
    if !agent.is_signer {
        return Err(e(Err::NotSigner));
    }
    if guard.owner != program || market.owner != program {
        return Err(e(Err::BadAccount));
    }
    let (gpda, _) = guard_pda(program, agent.key);
    if gpda != *guard.key {
        return Err(e(Err::BadAccount));
    }
    let now = Clock::get()?.unix_timestamp;

    // 1) guard: enforce daily cap before any money moves
    {
        let mut g = guard.try_borrow_mut_data()?;
        if g.len() != GUARD_LEN {
            return Err(e(Err::BadAccount));
        }
        if g[88] != 0 {
            return Err(e(Err::GuardRevoked));
        }
        let cap = rd_u64(&g, 64);
        let start = rd_i64(&g, 72);
        let mut spent = rd_u64(&g, 80);
        let mut window = start;
        if now >= start.checked_add(DAY).ok_or(e(Err::Overflow))? {
            window = now;
            spent = 0;
        }
        let new_spent = spent.checked_add(amount).ok_or(e(Err::Overflow))?;
        if new_spent > cap {
            msg!("cap exceeded: spent {} + {} > cap {}", spent, amount, cap);
            return Err(e(Err::CapExceeded));
        }
        wr_i64(&mut g, 72, window);
        wr_u64(&mut g, 80, new_spent);
    }

    // 2) market checks
    {
        let m = market.try_borrow_data()?;
        if m.len() != MARKET_LEN {
            return Err(e(Err::BadAccount));
        }
        if m[96] != 0 {
            return Err(e(Err::AlreadyResolved));
        }
        if now >= rd_i64(&m, 72) {
            return Err(e(Err::MarketClosed));
        }
    }

    // 3) position PDA (create on first bet)
    let (ppda, pbump) = pos_pda(program, market.key, agent.key);
    if ppda != *pos.key {
        return Err(e(Err::BadAccount));
    }
    if pos.data_is_empty() {
        create_pda(agent, pos, system, program, POS_LEN, &[POS_SEED, market.key.as_ref(), agent.key.as_ref(), &[pbump]])?;
        let mut p = pos.try_borrow_mut_data()?;
        p[0..32].copy_from_slice(market.key.as_ref());
        p[32..64].copy_from_slice(agent.key.as_ref());
    } else if pos.owner != program {
        return Err(e(Err::BadAccount));
    }

    // 4) move stake into the market account
    invoke(
        &solana_system_interface::instruction::transfer(agent.key, market.key, amount),
        &[agent.clone(), market.clone(), system.clone()],
    )?;

    // 5) book it
    let mut m = market.try_borrow_mut_data()?;
    let mut p = pos.try_borrow_mut_data()?;
    let (mo, po) = if side == 1 { (80, 64) } else { (88, 72) };
    let nm = rd_u64(&m, mo).checked_add(amount).ok_or(e(Err::Overflow))?;
    let np = rd_u64(&p, po).checked_add(amount).ok_or(e(Err::Overflow))?;
    wr_u64(&mut m, mo, nm);
    wr_u64(&mut p, po, np);
    msg!("bet side={} amount={}", side, amount);
    Ok(())
}

/// 4 Resolve { outcome u8 } accounts: resolver(s), market(w)
fn resolve(program: &Pubkey, accs: &[AccountInfo], d: &[u8]) -> ProgramResult {
    if d.len() != 1 || d[0] > 1 {
        return Err(e(Err::BadInstruction));
    }
    let it = &mut accs.iter();
    let resolver = next_account_info(it)?;
    let market = next_account_info(it)?;
    if !resolver.is_signer {
        return Err(e(Err::NotSigner));
    }
    if market.owner != program {
        return Err(e(Err::BadAccount));
    }
    let mut m = market.try_borrow_mut_data()?;
    if m.len() != MARKET_LEN || m[32..64] != *resolver.key.as_ref() {
        return Err(e(Err::Unauthorized));
    }
    if m[96] != 0 {
        return Err(e(Err::AlreadyResolved));
    }
    if Clock::get()?.unix_timestamp < rd_i64(&m, 72) {
        return Err(e(Err::MarketOpen));
    }
    m[96] = 1;
    m[97] = d[0];
    Ok(())
}

/// 5 Claim accounts: bettor(s,w), market(w), position(w)
/// Winner payout = stake_on_winning_side * (yes+no) / winning_side_total.
/// If nobody backed the winning side the market is void and stakes are refunded.
fn claim(program: &Pubkey, accs: &[AccountInfo], d: &[u8]) -> ProgramResult {
    if !d.is_empty() {
        return Err(e(Err::BadInstruction));
    }
    let it = &mut accs.iter();
    let bettor = next_account_info(it)?;
    let market = next_account_info(it)?;
    let pos = next_account_info(it)?;
    if !bettor.is_signer {
        return Err(e(Err::NotSigner));
    }
    if market.owner != program || pos.owner != program {
        return Err(e(Err::BadAccount));
    }
    let (ppda, _) = pos_pda(program, market.key, bettor.key);
    if ppda != *pos.key {
        return Err(e(Err::BadAccount));
    }
    let payout: u64;
    {
        let m = market.try_borrow_data()?;
        let mut p = pos.try_borrow_mut_data()?;
        if m.len() != MARKET_LEN || p.len() != POS_LEN {
            return Err(e(Err::BadAccount));
        }
        if m[96] == 0 {
            return Err(e(Err::NotResolved));
        }
        if p[80] != 0 {
            return Err(e(Err::AlreadyClaimed));
        }
        let yes = rd_u64(&m, 80);
        let no = rd_u64(&m, 88);
        let (win_total, my_win, my_total) = if m[97] == 1 {
            (yes, rd_u64(&p, 64), rd_u64(&p, 64) + rd_u64(&p, 72))
        } else {
            (no, rd_u64(&p, 72), rd_u64(&p, 64) + rd_u64(&p, 72))
        };
        let pool = yes.checked_add(no).ok_or(e(Err::Overflow))?;
        payout = if win_total == 0 {
            my_total // void: refund
        } else {
            ((my_win as u128).checked_mul(pool as u128).ok_or(e(Err::Overflow))? / win_total as u128) as u64
        };
        if payout == 0 {
            return Err(e(Err::NoPayout));
        }
        p[80] = 1;
    }
    // market is program-owned: move lamports directly. Pool lamports sit above rent minimum.
    **market.try_borrow_mut_lamports()? = market
        .lamports()
        .checked_sub(payout)
        .ok_or(e(Err::Overflow))?;
    **bettor.try_borrow_mut_lamports()? = bettor
        .lamports()
        .checked_add(payout)
        .ok_or(e(Err::Overflow))?;
    msg!("claimed {}", payout);
    Ok(())
}
