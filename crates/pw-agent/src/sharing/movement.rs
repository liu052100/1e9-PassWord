use super::*;
use pw_core::keys::{open_attachment, seal_attachment, AttachmentKey};

fn incomplete() -> AgentError {
    AgentError::new(LocalErrorCode::MoveIncomplete, "两份都在，请检查原条目")
}
impl Agent {
    async fn commit_group(&self, g: Uuid) -> AgentResult<()> {
        if self.with_state(|u| Ok(u.shares.links.contains_key(&g)))? {
            self.sync_link(g).await?;
        } else if self.mode() == Some(Mode::Sync) {
            self.sync_guarded().await?;
        }
        Ok(())
    }
    pub(crate) async fn copy_move(
        &self,
        caller: &Caller,
        r: &UpdateItemRequest,
        dest: Uuid,
        revision: &Arc<()>,
    ) -> AgentResult<Option<ItemSaved>> {
        let id = r.item_id;
        let (src, version, moving) = self.with_state(|u| {
            u.check_revision(revision)?;
            let s = u.item(id)?;
            u.group(dest)?;
            u.check_write(s.group_id)?;
            u.check_write(dest)?;
            Ok((
                s.group_id,
                s.version,
                s.group_id != dest && (u.shared(s.group_id) || u.shared(dest)),
            ))
        })?;
        if !moving {
            return Ok(None);
        }
        if caller.channel == Channel::Mcp {
            return Err(AgentError::channel_not_allowed("此移动需要回收原条目"));
        }
        let epoch = self.epoch();
        let _gate = self.sync_gate.lock().await;
        let marker = format!("move:{id}");
        let prior = lock(&self.store).meta_json::<(u64, ItemSaved)>(&marker)?;
        if prior
            .as_ref()
            .is_some_and(|(v, s)| *v != version || s.group_id != dest)
        {
            return Err(incomplete());
        }
        self.commit_group(src)
            .await
            .map_err(|e| if prior.is_some() { incomplete() } else { e })?;
        if prior.is_none() {
            self.commit_group(dest).await?;
        }
        self.check_epoch(epoch)?;
        let saved = if let Some((_, s)) = prior {
            s
        } else {
            self.write(|u, main, rng, now, pending| {
                let s = u.item(id)?;
                if s.version != version || s.group_id != src {
                    return Err(conflict());
                }
                u.check_write(src)?;
                u.check_write(dest)?;
                let mut it = s.item.clone();
                it.apply_patch(&r.patch, now, u.device_id, rng)?;
                it.touch(now, u.device_id);
                if s.item.sensitivity == Sensitivity::High {
                    it.sensitivity = Sensitivity::High
                }
                it.ai_readable &= s.item.ai_readable;
                u.check_item(dest, None, &it)?;
                for a in &mut it.attachments {
                    let data = u
                        .database(main, src)
                        .blob(a.blob_id)?
                        .ok_or_else(|| AgentError::not_found("原附件尚未同步"))?;
                    let plain = open_attachment(&a.key, u.account_for(src), a.blob_id, &data)?;
                    a.key = AttachmentKey::generate(rng);
                    a.blob_id = new_id(rng);
                    let ct = seal_attachment(&a.key, u.account_for(dest), a.blob_id, &plain, rng)?;
                    u.database(main, dest).put_blob(a.blob_id, &ct, false)?;
                }
                crate::ssh::fill_ssh_public_fields(&mut it, rng);
                let saved = u.create_item(main, pending, dest, it, now, rng)?;
                main.meta_set_json(&marker, &(version, &saved))?;
                Ok(saved)
            })?
        };
        self.commit_group(dest).await?;
        self.check_epoch(epoch)?;
        self.with_state(|u| {
            let main = lock(&self.store);
            let db = u.database(&main, dest);
            if db.is_pending(saved.item_id, saved.version)?
                || u.item(saved.item_id)?.group_id != dest
            {
                return Err(conflict());
            }
            Ok(())
        })?;
        self.write(|u, db, rng, now, pending| {
            let s = u.item(id)?;
            if s.version != version || s.group_id != src {
                return Err(incomplete());
            }
            let mut item = s.item.clone();
            item.trashed = true;
            item.touch(now, u.device_id);
            u.write_item(db, pending, id, item, src, now, rng)
        })
        .map_err(|_| incomplete())?;
        if self.commit_group(src).await.is_err() {
            self.with_state(|u| {
                let main = lock(&self.store);
                let db = u.database(&main, src);
                if db.is_pending(id, version + 1)? {
                    db.atomic(|| {
                        db.drain_pending(id)?;
                        db.drain_pending(key_record_id(id))?;
                        Ok(())
                    })?;
                }
                Ok(())
            })?;
            if let Some(u) = lock(&self.state).as_mut() {
                u.reload(&lock(&self.store))?;
                self.reload_shared(u, src)?;
            }
            return Err(incomplete());
        }
        lock(&self.store).meta_del(&marker)?;
        Ok(Some(saved))
    }
}
