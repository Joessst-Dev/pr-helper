import { useEffect } from "react";
import { listen } from "@tauri-apps/api/event";
import { useQueryClient } from "@tanstack/react-query";
import type { ProgressEvent } from "./bindings/ProgressEvent";
import type { Review } from "./bindings/Review";
import type { SkillChatFetching } from "./bindings/SkillChatFetching";

/** Keeps the query cache in sync with backend events. Mount once at the app root. */
export function useBackendEvents() {
  const qc = useQueryClient();
  useEffect(() => {
    const unlisteners = [
      listen<Review>("review-updated", (e) => {
        qc.invalidateQueries({ queryKey: ["review", e.payload.id] });
        qc.invalidateQueries({ queryKey: ["reviews"] });
        qc.invalidateQueries({ queryKey: ["prs"] });
        qc.invalidateQueries({ queryKey: ["pr"] });
        // Posting a review adds comments.
        qc.invalidateQueries({ queryKey: ["pr-comments"] });
      }),
      listen("tracked-updated", () => {
        qc.invalidateQueries({ queryKey: ["tracked"] });
        qc.invalidateQueries({ queryKey: ["prs"] });
        qc.invalidateQueries({ queryKey: ["pr"] });
      }),
    ];
    return () => {
      unlisteners.forEach((p) => p.then((off) => off()));
    };
  }, [qc]);
}

/** Live progress lines for one review. */
export function useReviewProgress(reviewId: string | undefined, onEvent: (e: ProgressEvent) => void) {
  useEffect(() => {
    if (!reviewId) return;
    const off = listen<ProgressEvent>("review-progress", (e) => {
      if (e.payload.reviewId === reviewId) onEvent(e.payload);
    });
    return () => {
      off.then((f) => f());
    };
  }, [reviewId, onEvent]);
}

/** Tells when a skill chat turn starts or finishes fetching its repository. */
export function useSkillChatFetching(onEvent: (e: SkillChatFetching) => void) {
  useEffect(() => {
    const off = listen<SkillChatFetching>("skill-chat-fetching", (e) => onEvent(e.payload));
    return () => {
      off.then((f) => f());
    };
  }, [onEvent]);
}
