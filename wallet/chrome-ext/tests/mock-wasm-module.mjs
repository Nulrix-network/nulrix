import { mockWasm } from './helpers.mjs';
const m = mockWasm();
export default m.default;
export const { generate_mnemonic, validate_mnemonic, derive_account, validate_address, address_kind, sign_testnet_claim, verify_testnet_claim, estimate_fee, build_signed_v7_tx } = m;
export const calls = m.calls;
