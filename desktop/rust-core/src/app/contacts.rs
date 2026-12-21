//! 通讯录的读写 (Go `api_contacts.go`): 读单个联系人、保存 (以本机缓存的原卡片为底, 见 `contacts_patch`)、
//! 删除、移动、通讯录容器的管理。

use std::{collections::HashSet, sync::Arc};

use serde_json::{Map, Value, json};

use super::{
    App, Args,
    args::reply,
    calendar_support::{
        ADDRESS_BOOK, CONTACT_CARD, Creates, Updates, go_arg, id_set, new_uuid, object, set_pim,
        without_nulls,
    },
    contacts_form::{ContactForm, contact_form_from},
    contacts_patch::{ContactOrig, contact_props, drop_unchanged, merge_photo},
};
use crate::{AppError, AppResult, store::StoreError};

/// 联系人照片的本地路径。照片可能是 data URI 或服务器 blob, 统一经此输出 (由本地路径的处理方提供)。
pub(crate) const CONTACT_PHOTO_PATH: &str = "/czl-contact-photo";

pub(super) async fn dispatch(
    app: &Arc<App>,
    method: &str,
    args: &Args,
) -> Option<AppResult<Value>> {
    Some(match method {
        "GetContact" => {
            async {
                reply(
                    app.get_contact(&args.get::<String>(0)?, &args.get::<String>(1)?)
                        .await?,
                )
            }
            .await
        }
        "SaveContact" => {
            async {
                let form: ContactForm = go_arg(args, 0, method)?;
                reply(app.save_contact(form).await?)
            }
            .await
        }
        "DeleteContacts" => {
            async {
                let ids: Option<Vec<String>> = args.get(1)?;
                app.delete_contacts(&args.get::<String>(0)?, &ids.unwrap_or_default())
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        "MoveContacts" => {
            async {
                let ids: Option<Vec<String>> = args.get(1)?;
                app.move_contacts(
                    &args.get::<String>(0)?,
                    &ids.unwrap_or_default(),
                    &args.get::<String>(2)?,
                )
                .await?;
                Ok(Value::Null)
            }
            .await
        }
        "SaveAddressBook" => {
            async {
                reply(
                    app.save_address_book(
                        &args.get::<String>(0)?,
                        &args.get::<String>(1)?,
                        &args.get::<String>(2)?,
                    )
                    .await?,
                )
            }
            .await
        }
        "DeleteAddressBook" => {
            async {
                app.delete_address_book(&args.get::<String>(0)?, &args.get::<String>(1)?)
                    .await?;
                Ok(Value::Null)
            }
            .await
        }
        _ => return None,
    })
}

impl App {
    /// 读联系人。本机没有时先增量同步通讯录再读一次。
    async fn get_contact(&self, account_id: &str, id: &str) -> AppResult<ContactForm> {
        let read = || {
            let (acc, id) = (account_id.to_owned(), id.to_owned());
            self.with_store(move |st| Ok(st.contact(&acc, &id)))
        };
        let mut raw = read().await?;
        if matches!(raw, Err(StoreError::NotFound))
            && self.resync_pim_type(account_id, CONTACT_CARD).await
        {
            raw = read().await?;
        }
        let raw = raw?;
        let mut f = contact_form_from(&raw);
        f.account_id = account_id.to_owned();
        let acc = account_id.to_owned();
        let (uids, books) = self
            .with_store(move |st| {
                Ok((
                    st.contact_uids(&acc).unwrap_or_default(),
                    st.address_books().unwrap_or_default(),
                ))
            })
            .await?;
        // 相关的人指向通讯录里的联系人 (以 uid 为键) 时告诉界面是哪一个, 界面显示其名字。
        if let Some(related) = f.related.as_mut() {
            for r in related {
                if let Some((id, _)) = uids
                    .iter()
                    .find(|(_, uid)| !uid.is_empty() && **uid == r.value)
                {
                    r.contact_id.clone_from(id);
                }
            }
        }
        if !f.members.is_empty() {
            let want: HashSet<&String> = f.members.iter().collect();
            let mut ids: Vec<String> = uids
                .into_iter()
                .filter(|(_, uid)| !uid.is_empty() && want.contains(uid))
                .map(|(id, _)| id)
                .collect();
            ids.sort();
            if !ids.is_empty() {
                f.member_ids = Some(ids);
            }
        }
        for b in books {
            if b.account_id == account_id && b.id == f.address_book_id {
                f.read_only = b
                    .my_rights
                    .as_ref()
                    .is_some_and(|r| !r.get("mayWrite").copied().unwrap_or(false));
            }
        }
        if !f.photo.is_empty() || f.photo_url.starts_with("blob:") {
            f.photo_url = format!("{CONTACT_PHOTO_PATH}?account={account_id}&id={id}");
        }
        Ok(f)
    }

    /// 新建或修改联系人, 返回 id。
    async fn save_contact(&self, mut f: ContactForm) -> AppResult<String> {
        let s = self.pim_syncer(&f.account_id).await?;
        if f.kind == "group" {
            self.resolve_members(&mut f).await?;
        }
        self.resolve_related(&mut f).await;
        // 修改时以本机缓存里的原卡片为底, 编辑器不认识的属性与条目 key 不丢; 读不到就整体重写。
        let orig = if f.id.is_empty() {
            None
        } else {
            let (acc, id) = (f.account_id.clone(), f.id.clone());
            self.with_store(move |st| Ok(st.contact(&acc, &id).ok()))
                .await
                .ok()
                .flatten()
                .and_then(|raw| ContactOrig::new(&raw))
        };
        let mut props = contact_props(&f, orig.as_ref())?;
        drop_unchanged(&mut props, &f, orig.as_ref());

        if f.id.is_empty() {
            // 服务器不会自动生成 uid; 没有 uid 的联系人无法被群组引用, 也会让 CardDAV 客户端报错。
            props.insert("uid".into(), json!(format!("urn:uuid:{}", new_uuid())));
            if f.address_book_id.is_empty() {
                return Err(AppError::new(2111, "address book is required"));
            }
            props.insert("@type".into(), json!("Card"));
            props.insert("version".into(), json!("1.0"));
            props.insert("addressBookIds".into(), id_set(&f.address_book_id));
            let mut create = Creates::new();
            create.insert("new".into(), Value::Object(without_nulls(&props)));
            let created = set_pim(
                &s,
                &f.account_id,
                CONTACT_CARD,
                &create,
                &Updates::new(),
                &[],
                &Map::new(),
            )
            .await?;
            return Ok(created.get("new").cloned().unwrap_or_default());
        }

        if !f.address_book_id.is_empty() {
            props.insert("addressBookIds".into(), id_set(&f.address_book_id));
        }
        if f.photo_changed {
            let (acc, id) = (f.account_id.clone(), f.id.clone());
            let raw = self
                .with_store(move |st| Ok(st.contact(&acc, &id)?))
                .await?;
            props.insert("media".into(), merge_photo(&raw, &f.photo));
        }
        let mut update = Updates::new();
        update.insert(f.id.clone(), props);
        set_pim(
            &s,
            &f.account_id,
            CONTACT_CARD,
            &Creates::new(),
            &update,
            &[],
            &Map::new(),
        )
        .await?;
        Ok(f.id)
    }

    /// 相关的人选的是通讯录里的联系人时, 以对方的 uid 为键 (与群组成员的引用方式相同);
    /// 对方没有 uid 或已不在时退回界面给的名字。
    async fn resolve_related(&self, f: &mut ContactForm) {
        if !f.related.iter().flatten().any(|r| !r.contact_id.is_empty()) {
            return;
        }
        let acc = f.account_id.clone();
        let uids = self
            .with_store(move |st| Ok(st.contact_uids(&acc).unwrap_or_default()))
            .await
            .unwrap_or_default();
        for r in f.related.iter_mut().flatten() {
            if let Some(uid) = uids.get(&r.contact_id).filter(|u| !u.is_empty()) {
                r.value.clone_from(uid);
            }
        }
    }

    /// 把成员 id 换成 uid; 缺 uid 的旧联系人先补上。
    async fn resolve_members(&self, f: &mut ContactForm) -> AppResult<()> {
        self.store()?;
        let s = self.pim_syncer(&f.account_id).await?;
        let acc = f.account_id.clone();
        let uids = self
            .with_store(move |st| Ok(st.contact_uids(&acc)?))
            .await?;
        f.members.clear();
        let mut fix = Updates::new();
        for id in f.member_ids.iter().flatten() {
            let Some(uid) = uids.get(id) else {
                continue;
            };
            let uid = if uid.is_empty() {
                let fresh = format!("urn:uuid:{}", new_uuid());
                fix.insert(id.clone(), object(json!({"uid": fresh})));
                fresh
            } else {
                uid.clone()
            };
            f.members.push(uid);
        }
        if !fix.is_empty() {
            set_pim(
                &s,
                &f.account_id,
                CONTACT_CARD,
                &Creates::new(),
                &fix,
                &[],
                &Map::new(),
            )
            .await?;
        }
        Ok(())
    }

    async fn delete_contacts(&self, account_id: &str, ids: &[String]) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        set_pim(
            &s,
            account_id,
            CONTACT_CARD,
            &Creates::new(),
            &Updates::new(),
            ids,
            &Map::new(),
        )
        .await?;
        Ok(())
    }

    /// 把联系人移到同账号的另一个通讯录。
    async fn move_contacts(&self, account_id: &str, ids: &[String], book: &str) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        let update: Updates = ids
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    Map::from_iter([("addressBookIds".to_owned(), id_set(book))]),
                )
            })
            .collect();
        set_pim(
            &s,
            account_id,
            CONTACT_CARD,
            &Creates::new(),
            &update,
            &[],
            &Map::new(),
        )
        .await?;
        Ok(())
    }

    /// 新建或重命名通讯录, 返回 id。
    async fn save_address_book(&self, account_id: &str, id: &str, name: &str) -> AppResult<String> {
        let s = self.pim_syncer(account_id).await?;
        let name = name.trim();
        if name.is_empty() {
            return Err(AppError::new(2114, "address book name is required"));
        }
        if id.is_empty() {
            let mut create = Creates::new();
            create.insert("book".into(), json!({"name": name, "isSubscribed": true}));
            let created = set_pim(
                &s,
                account_id,
                ADDRESS_BOOK,
                &create,
                &Updates::new(),
                &[],
                &Map::new(),
            )
            .await?;
            return Ok(created.get("book").cloned().unwrap_or_default());
        }
        let mut update = Updates::new();
        update.insert(id.to_owned(), object(json!({"name": name})));
        set_pim(
            &s,
            account_id,
            ADDRESS_BOOK,
            &Creates::new(),
            &update,
            &[],
            &Map::new(),
        )
        .await?;
        Ok(id.to_owned())
    }

    /// 删除通讯录及其中的联系人。
    async fn delete_address_book(&self, account_id: &str, id: &str) -> AppResult<()> {
        let s = self.pim_syncer(account_id).await?;
        set_pim(
            &s,
            account_id,
            ADDRESS_BOOK,
            &Creates::new(),
            &Updates::new(),
            &[id.to_owned()],
            &object(json!({"onDestroyRemoveContents": true})),
        )
        .await?;
        s.resync_pim(account_id, CONTACT_CARD).await;
        Ok(())
    }
}
