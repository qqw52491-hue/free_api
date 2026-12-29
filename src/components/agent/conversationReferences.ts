export type ConversationReference = { session_id: string; title: string };

// Keep the pointer in the same durable user message across queuing, resume and history.
// A title is metadata, never a tool argument to resolve by or a copy of the transcript.
const marker = "【只读对话引用 · task_store.sessions】";

export function conversationPointer(source: ConversationReference): ConversationReference {
    return {
        session_id: source.session_id,
        title: Array.from(source.title.trim() || "未命名对话").slice(0, 120).join(""),
    };
}

export function withConversationReferences(text: string, refs: ConversationReference[]) {
    if (!refs.length) return text;
    const metadata = JSON.stringify(refs.map(conversationPointer));
    return [text, marker + metadata].filter(Boolean).join("\n\n");
}

export function splitConversationReferences(content: string): { text: string; references: ConversationReference[] } {
    // JSON escapes newlines. A second occurrence in a quoted title therefore
    // cannot hide the actual marker starting the final line.
    const at = content.lastIndexOf("\n") + 1;
    if (content.startsWith(marker, at)) {
        try {
            const values: unknown = JSON.parse(content.slice(at + marker.length));
            if (Array.isArray(values) && values.length && values.every(item =>
                typeof item?.session_id === "string" && item.session_id.trim() && typeof item.title === "string"
            )) {
                return { text: content.slice(0, at).trimEnd(), references: values.map(conversationPointer) };
            }
        } catch { /* Incomplete or quoted text remains visible. */ }
    }
    return { text: content, references: [] };
}
