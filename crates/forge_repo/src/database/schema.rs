// @generated automatically by Diesel CLI.

diesel::table! {
    conversation_history (id) {
        id -> BigInt,
        conversation_id -> Text,
        messages -> Text,
    }
}

diesel::table! {
    conversations (conversation_id) {
        conversation_id -> Text,
        title -> Nullable<Text>,
        workspace_id -> BigInt,
        context -> Nullable<Text>,
        created_at -> Timestamp,
        updated_at -> Nullable<Timestamp>,
        metrics -> Nullable<Text>,
    }
}

diesel::table! {
    workspaces (workspace_id) {
        workspace_id -> BigInt,
        path -> Text,
        created_at -> Timestamp,
        last_accessed_at -> Timestamp,
    }
}

diesel::allow_tables_to_appear_in_same_query!(conversation_history, conversations, workspaces,);
