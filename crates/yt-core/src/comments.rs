//! Комментарии к видео (Фаза 4, чтение): первая страница, сортировка, подгрузка, ответы.
//!
//! Путь как у сайта: `next {videoId}` → в разделе `comment-item-section` токен продолжения
//! → `next {continuation}` → заголовок (число комментариев, меню «Популярные / Новые» с
//! токенами) и ветки. YouTube отдаёт ветки в двух видах, разбираем оба:
//! - новый (с 2024): `commentThreadRenderer.commentViewModel.commentViewModel.commentKey`,
//!   а сами данные — в `frameworkUpdates.entityBatchUpdate.mutations[].payload.commentEntityPayload`;
//! - старый: `commentThreadRenderer.comment.commentRenderer` с `contentText`, `authorText` и т. д.
//!
//! Ответы на ветку — `commentRepliesRenderer` → токен → `next {continuation}` → `commentViewModel`
//! / `commentRenderer` (в продолжении ответов могут прийти сразу без обёртки `commentThreadRenderer`).

use std::collections::HashMap;

use serde_json::Value;

use crate::json_util::{find_continuation, text};

/// Один комментарий или ответ.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub author_channel_id: String,
    pub author_avatar_url: Option<String>,
    /// Текст с переносами строк.
    pub text: String,
    /// «2 дня назад» (на языке запроса).
    pub published_text: String,
    /// «1,2 тыс.» или пусто.
    pub like_count_text: String,
    /// Сколько ответов («12»), пусто — ответов нет.
    pub reply_count_text: String,
    /// Токен для загрузки ответов.
    pub replies_token: Option<String>,
    pub is_pinned: bool,
    /// Автор комментария — автор видео.
    pub is_creator: bool,
    /// Сердечко от автора видео.
    pub hearted: bool,
    /// Ответ (уровень 1), а не ветка.
    pub is_reply: bool,
}

/// Вариант сортировки из меню заголовка.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortOption {
    /// «Популярные» / «Сначала новые».
    pub title: String,
    pub token: String,
    pub selected: bool,
}

/// Страница комментариев.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CommentsPage {
    /// «1 234 комментария» — только на первой странице.
    pub count_text: String,
    pub sort_options: Vec<SortOption>,
    pub comments: Vec<Comment>,
    pub continuation: Option<String>,
    /// Комментарии отключены автором.
    pub disabled: bool,
}

/// Токен раздела комментариев из ответа `next` для видео. `None` — комментариев нет / отключены.
pub fn find_comments_token(next: &Value) -> Option<String> {
    let mut sections = Vec::new();
    crate::json_util::collect_key(next, "itemSectionRenderer", &mut sections);
    for s in sections {
        let id = s
            .get("sectionIdentifier")
            .and_then(Value::as_str)
            .unwrap_or("");
        let target = s.get("targetId").and_then(Value::as_str).unwrap_or("");
        if id == "comment-item-section" || target == "comments-section" {
            if let Some(t) = find_continuation(s) {
                return Some(t);
            }
        }
    }
    // Запасной путь: панель «Комментарии» (engagement panel).
    let mut panels = Vec::new();
    crate::json_util::collect_key(next, "engagementPanelSectionListRenderer", &mut panels);
    panels
        .into_iter()
        .filter(|p| {
            p.get("panelIdentifier").and_then(Value::as_str)
                == Some("engagement-panel-comments-section")
        })
        .find_map(find_continuation)
}

/// Признак «Комментарии отключены» в ответе `next`.
pub fn comments_disabled(next: &Value) -> bool {
    let mut msgs = Vec::new();
    crate::json_util::collect_key(next, "messageRenderer", &mut msgs);
    let s = serde_json::to_string(next).unwrap_or_default();
    (!msgs.is_empty() && find_comments_token(next).is_none())
        || s.contains("\"commentsDisabled\":true")
}

fn entity_payloads(v: &Value) -> HashMap<String, &Value> {
    let mut out = HashMap::new();
    let Some(muts) = v
        .pointer("/frameworkUpdates/entityBatchUpdate/mutations")
        .and_then(Value::as_array)
    else {
        return out;
    };
    for m in muts {
        let key = m.get("entityKey").and_then(Value::as_str).unwrap_or("");
        if let Some(p) = m.pointer("/payload/commentEntityPayload") {
            out.insert(key.to_string(), p);
        }
    }
    out
}

fn str_at<'a>(v: &'a Value, ptr: &str) -> &'a str {
    v.pointer(ptr).and_then(Value::as_str).unwrap_or("")
}

fn from_view_model(vm: &Value, payloads: &HashMap<String, &Value>) -> Option<Comment> {
    let key = vm.get("commentKey").and_then(Value::as_str)?;
    let p = payloads.get(key)?;
    let avatar = p
        .pointer("/author/avatarThumbnailUrl")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            p.pointer("/avatar/image/sources")
                .and_then(Value::as_array)
                .and_then(|a| a.last())
                .and_then(|s| s.get("url"))
                .and_then(Value::as_str)
                .map(str::to_string)
        });
    let reply_count = str_at(p, "/toolbar/replyCount").to_string();
    Some(Comment {
        id: str_at(p, "/properties/commentId").to_string(),
        author: str_at(p, "/author/displayName").to_string(),
        author_channel_id: str_at(p, "/author/channelId").to_string(),
        author_avatar_url: avatar,
        text: str_at(p, "/properties/content/content").to_string(),
        published_text: str_at(p, "/properties/publishedTime").to_string(),
        like_count_text: {
            let l = str_at(p, "/toolbar/likeCountNotliked").trim().to_string();
            if l == "0" {
                String::new()
            } else {
                l
            }
        },
        reply_count_text: if reply_count == "0" {
            String::new()
        } else {
            reply_count
        },
        replies_token: None,
        is_pinned: vm.get("pinnedText").is_some(),
        is_creator: p
            .pointer("/author/isCreator")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        hearted: str_at(p, "/toolbar/heartState") == "TOOLBAR_HEART_STATE_HEARTED",
        is_reply: p
            .pointer("/properties/replyLevel")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            > 0,
    })
}

fn from_renderer(r: &Value) -> Option<Comment> {
    let id = r.get("commentId").and_then(Value::as_str)?.to_string();
    let reply_count = r
        .get("replyCount")
        .and_then(Value::as_u64)
        .map(|n| n.to_string())
        .unwrap_or_default();
    Some(Comment {
        id,
        author: r.get("authorText").map(text).unwrap_or_default(),
        author_channel_id: str_at(r, "/authorEndpoint/browseEndpoint/browseId").to_string(),
        author_avatar_url: r
            .pointer("/authorThumbnail/thumbnails")
            .and_then(Value::as_array)
            .and_then(|a| a.last())
            .and_then(|t| t.get("url"))
            .and_then(Value::as_str)
            .map(str::to_string),
        text: r.get("contentText").map(text).unwrap_or_default(),
        published_text: r.get("publishedTimeText").map(text).unwrap_or_default(),
        like_count_text: r.get("voteCount").map(text).unwrap_or_default(),
        reply_count_text: if reply_count == "0" {
            String::new()
        } else {
            reply_count
        },
        replies_token: None,
        is_pinned: r.get("pinnedCommentBadge").is_some(),
        is_creator: r
            .get("authorIsChannelOwner")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        hearted: r
            .pointer("/actionButtons/commentActionButtonsRenderer/creatorHeart/creatorHeartRenderer/isHearted")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        is_reply: false,
    })
}

/// Элементы продолжения: `onResponseReceivedEndpoints[].{reloadContinuationItemsCommand|appendContinuationItemsAction}.continuationItems`.
fn continuation_items(v: &Value) -> Vec<&Value> {
    let mut out = Vec::new();
    if let Some(eps) = v
        .get("onResponseReceivedEndpoints")
        .and_then(Value::as_array)
    {
        for ep in eps {
            for k in [
                "reloadContinuationItemsCommand",
                "appendContinuationItemsAction",
            ] {
                if let Some(items) = ep
                    .get(k)
                    .and_then(|c| c.get("continuationItems"))
                    .and_then(Value::as_array)
                {
                    out.extend(items.iter());
                }
            }
        }
    }
    out
}

/// Разбор ответа `next {continuation}` для комментариев или ответов.
pub fn parse_comments(v: &Value) -> CommentsPage {
    let payloads = entity_payloads(v);
    let mut page = CommentsPage::default();
    for item in continuation_items(v) {
        if let Some(h) = item.get("commentsHeaderRenderer") {
            page.count_text = h
                .get("countText")
                .or_else(|| h.get("commentsCount"))
                .map(text)
                .unwrap_or_default();
            if let Some(menu) = h
                .pointer("/sortMenu/sortFilterSubMenuRenderer/subMenuItems")
                .and_then(Value::as_array)
            {
                page.sort_options = menu
                    .iter()
                    .filter_map(|m| {
                        Some(SortOption {
                            title: m.get("title").and_then(Value::as_str)?.to_string(),
                            token: m
                                .pointer("/serviceEndpoint/continuationCommand/token")
                                .and_then(Value::as_str)?
                                .to_string(),
                            selected: m.get("selected").and_then(Value::as_bool).unwrap_or(false),
                        })
                    })
                    .collect();
            }
        } else if let Some(t) = item.get("commentThreadRenderer") {
            let c = t
                .pointer("/commentViewModel/commentViewModel")
                .and_then(|vm| from_view_model(vm, &payloads))
                .or_else(|| {
                    t.pointer("/comment/commentRenderer")
                        .and_then(from_renderer)
                });
            if let Some(mut c) = c {
                c.replies_token = t.get("replies").and_then(find_continuation);
                if c.replies_token.is_some() && c.reply_count_text.is_empty() {
                    c.reply_count_text = "…".into();
                }
                page.comments.push(c);
            }
        } else if let Some(vm) = item.get("commentViewModel") {
            if let Some(mut c) = from_view_model(vm, &payloads) {
                c.is_reply = true;
                page.comments.push(c);
            }
        } else if let Some(r) = item.get("commentRenderer") {
            if let Some(mut c) = from_renderer(r) {
                c.is_reply = true;
                page.comments.push(c);
            }
        } else if item.get("continuationItemRenderer").is_some() {
            page.continuation = find_continuation(item);
        }
    }
    page
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn new_format() -> Value {
        json!({
            "onResponseReceivedEndpoints": [
                {"reloadContinuationItemsCommand": {"continuationItems": [
                    {"commentsHeaderRenderer": {
                        "countText": {"runs": [{"text": "1 234"}, {"text": " комментария"}]},
                        "sortMenu": {"sortFilterSubMenuRenderer": {"subMenuItems": [
                            {"title": "Популярные", "selected": true, "serviceEndpoint": {"continuationCommand": {"token": "TOP"}}},
                            {"title": "Сначала новые", "selected": false, "serviceEndpoint": {"continuationCommand": {"token": "NEW"}}}
                        ]}}
                    }}
                ]}},
                {"reloadContinuationItemsCommand": {"continuationItems": [
                    {"commentThreadRenderer": {
                        "commentViewModel": {"commentViewModel": {"commentKey": "K1", "pinnedText": "Закреплено"}},
                        "replies": {"commentRepliesRenderer": {"contents": [
                            {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "REPLIES1"}}}}
                        ]}}
                    }},
                    {"commentThreadRenderer": {"commentViewModel": {"commentViewModel": {"commentKey": "K2"}}}},
                    {"commentThreadRenderer": {"commentViewModel": {"commentViewModel": {"commentKey": "MISSING"}}}},
                    {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "MORE"}}}}
                ]}}
            ],
            "frameworkUpdates": {"entityBatchUpdate": {"mutations": [
                {"entityKey": "K1", "payload": {"commentEntityPayload": {
                    "properties": {"commentId": "Ugx1", "content": {"content": "Первый!\nВторая строка"}, "publishedTime": "2 дня назад", "replyLevel": 0},
                    "author": {"displayName": "@автор", "channelId": "UCaaaa", "avatarThumbnailUrl": "https://yt3.ggpht.com/a", "isCreator": true},
                    "toolbar": {"likeCountNotliked": "1,2 тыс.", "replyCount": "12", "heartState": "TOOLBAR_HEART_STATE_HEARTED"}
                }}},
                {"entityKey": "K2", "payload": {"commentEntityPayload": {
                    "properties": {"commentId": "Ugx2", "content": {"content": "Второй"}, "publishedTime": "1 час назад"},
                    "author": {"displayName": "@кто-то", "channelId": "UCbbbb"},
                    "toolbar": {"likeCountNotliked": "0", "replyCount": "0"}
                }}}
            ]}}
        })
    }

    #[test]
    fn parses_new_view_model_format() {
        let p = parse_comments(&new_format());
        assert_eq!(p.count_text, "1 234 комментария");
        assert_eq!(p.sort_options.len(), 2);
        assert!(p.sort_options[0].selected);
        assert_eq!(p.sort_options[1].token, "NEW");
        assert_eq!(p.comments.len(), 2);
        let c = &p.comments[0];
        assert_eq!(c.id, "Ugx1");
        assert_eq!(c.text, "Первый!\nВторая строка");
        assert!(c.is_pinned && c.is_creator && c.hearted);
        assert_eq!(c.like_count_text, "1,2 тыс.");
        assert_eq!(c.reply_count_text, "12");
        assert_eq!(c.replies_token.as_deref(), Some("REPLIES1"));
        assert_eq!(p.comments[1].like_count_text, "");
        assert_eq!(p.comments[1].reply_count_text, "");
        assert_eq!(p.continuation.as_deref(), Some("MORE"));
    }

    #[test]
    fn parses_old_renderer_format_and_replies() {
        let v = json!({"onResponseReceivedEndpoints": [{"appendContinuationItemsAction": {"continuationItems": [
            {"commentThreadRenderer": {"comment": {"commentRenderer": {
                "commentId": "Ugz9", "authorText": {"simpleText": "@старый"},
                "authorEndpoint": {"browseEndpoint": {"browseId": "UCcccc"}},
                "contentText": {"runs": [{"text": "Привет, "}, {"text": "мир"}]},
                "publishedTimeText": {"runs": [{"text": "год назад"}]},
                "voteCount": {"simpleText": "5"}, "replyCount": 3, "authorIsChannelOwner": false
            }}}},
            {"commentRenderer": {"commentId": "Ugr1", "contentText": {"simpleText": "ответ"}, "authorText": {"simpleText": "@b"}}}
        ]}}]});
        let p = parse_comments(&v);
        assert_eq!(p.comments.len(), 2);
        assert_eq!(p.comments[0].text, "Привет, мир");
        assert_eq!(p.comments[0].reply_count_text, "3");
        assert!(!p.comments[0].is_reply);
        assert!(p.comments[1].is_reply);
        assert_eq!(p.continuation, None);
    }

    #[test]
    fn finds_comments_token_in_next() {
        let next = json!({"contents": {"twoColumnWatchNextResults": {"results": {"results": {"contents": [
            {"videoPrimaryInfoRenderer": {}},
            {"itemSectionRenderer": {"sectionIdentifier": "comment-item-section", "contents": [
                {"continuationItemRenderer": {"continuationEndpoint": {"continuationCommand": {"token": "COMMENTS"}}}}
            ]}}
        ]}}}}});
        assert_eq!(find_comments_token(&next).as_deref(), Some("COMMENTS"));
        assert!(!comments_disabled(&next));
        let off = json!({"contents": {"itemSectionRenderer": {"sectionIdentifier": "comment-item-section",
            "contents": [{"messageRenderer": {"text": {"runs": [{"text": "Комментарии отключены."}]}}}]}}});
        assert_eq!(find_comments_token(&off), None);
        assert!(comments_disabled(&off));
    }
}
