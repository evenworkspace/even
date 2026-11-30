import { invoke } from "@tauri-apps/api/core";

export type FeedbackCategory = "bug" | "idea" | "other";

// Send in-app feedback to the backend. Resolves to the channel that took it
// ("posthog" when sent, "local" when spilled to disk because no key was baked /
// the send failed). Rejects only when the message is empty.
export function sendFeedback(input: {
  message: string;
  email?: string;
  category: FeedbackCategory;
}): Promise<string> {
  return invoke<string>("send_feedback", {
    message: input.message,
    email: input.email?.trim() || null,
    category: input.category,
  });
}
