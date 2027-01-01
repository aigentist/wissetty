-- Messages that a compaction replaced by a summary, in the order of the rows
CREATE TABLE conversation_history (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    conversation_id TEXT NOT NULL,
    messages TEXT NOT NULL
);

CREATE INDEX idx_conversation_history_conversation ON conversation_history(conversation_id);
