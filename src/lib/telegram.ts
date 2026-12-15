import { invoke } from "@tauri-apps/api/core";

// Telegram surface: the Agent Pager experience in a Telegram chat.
//
// Unlike the phone pager, this is NOT end-to-end encrypted — the Bot API has no
// equivalent of the blind relay, so Telegram (and anyone holding the bot token)
// can read everything an agent prints. That is why the surface is off by default
// and each folder has to be opted in: `folders` below is the whole control.

export type TelegramStatus = {
  enabled: boolean;
  has_token: boolean;
  bot_username: string;
  paired: boolean;
  chat_label: string;
  paired_at: number;
  folders: string[];
};

export type TelegramPair = {
  code: string;
  /** t.me deep link that pairs in one tap. Empty if the bot username is unknown. */
  link: string;
  expires_at: number;
};

export const telegramStatus = () => invoke<TelegramStatus>("telegram_status");
export const telegramSetToken = (token: string) =>
  invoke<string>("telegram_set_token", { token });
export const telegramClearToken = () => invoke<void>("telegram_clear_token");
export const telegramPairBegin = () => invoke<TelegramPair>("telegram_pair_begin");
export const telegramUnpair = () => invoke<void>("telegram_unpair");
export const telegramSetEnabled = (enabled: boolean) =>
  invoke<void>("telegram_set_enabled", { enabled });
export const telegramSetFolder = (folder: string, enabled: boolean) =>
  invoke<string[]>("telegram_set_folder", { folder, enabled });
export const telegramTest = () => invoke<void>("telegram_test");

/** May this chat answer payments, saved details, keys and helper access? */
export const telegramCanApprove = () => invoke<boolean>("telegram_can_approve");
export const telegramAllowPayments = () => invoke<void>("telegram_allow_payments");

/** Human label for the settings row. */
export function telegramRowLabel(status: TelegramStatus | null): string {
  if (!status || !status.has_token) return "Off";
  if (!status.enabled) return "Off";
  if (!status.paired) return "Waiting to pair";
  const n = status.folders.length;
  return n === 1 ? "On, 1 folder" : `On, ${n} folders`;
}
