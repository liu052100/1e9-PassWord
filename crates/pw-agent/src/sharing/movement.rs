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
            self.sync_guarded(false).await?;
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
                reencrypt(u, main, rng, src, dest, &mut it)?;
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

fn reencrypt(
    u: &Unlocked,
    main: &Store,
    rng: &mut crate::vault::AgentRng,
    src: Uuid,
    dest: Uuid,
    it: &mut Item,
) -> AgentResult<()> {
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

    Ok(())
}

impl Agent {
    // 原地移动尚未发出时，两端可能已经由其他设备开启共享。
    pub(crate) fn convert_moves(&self) -> AgentResult<()> {
        let mut st = lock(&self.state);
        let u = st.as_mut().ok_or_else(AgentError::locked)?;
        if !u.shares.owned.iter().any(shared) {
            return Ok(());
        }
        let db = lock(&self.store);
        let mut rng = lock(&self.rng);
        let now = self.now();
        let result = db.atomic(|| {
            let mut moves = db
                .meta_json::<BTreeMap<Uuid, (u64, Uuid)>>("converted")?
                .unwrap_or_default();
            for r in db
                .pending()?
                .into_iter()
                .filter(|r| r.kind == Kind::Item && r.version > 1)
            {
                let id = r.record_id;
                let Some(prev) = db.version(id, r.version - 1)? else {
                    continue;
                };
                let src = prev.group_id;
                let dest = r.group_id;
                if src == dest || !u.shared(src) && !u.shared(dest) {
                    continue;
                }
                if u.check_write(src).is_err() || u.check_write(dest).is_err() {
                    continue;
                }
                let mut item = u.open_item_row(&db, &r)?;
                let tail = db.drain_pending(id)?;
                let split = tail
                    .iter()
                    .position(|v| v.version == r.version)
                    .ok_or_else(conflict)?;
                if tail[split..].iter().any(|v| v.group_id != dest) {
                    return Err(conflict());
                }
                let wraps = db.drain_pending(key_record_id(id))?;
                let moved = wraps
                    .iter()
                    .position(|w| w.group_id == dest)
                    .ok_or_else(conflict)?;
                db.add_rows(&wraps[..moved], true)?;
                db.add_rows(&tail[..split], true)?;
                u.reload(&db)?;
                let before = u.item(id)?;
                if before.item.sensitivity == Sensitivity::High {
                    item.sensitivity = Sensitivity::High
                }
                item.ai_readable &= before.item.ai_readable;
                reencrypt(u, &db, &mut rng, src, dest, &mut item)?;
                let saved = u.create_item(&db, true, dest, item.clone(), now, &mut rng)?;
                let mut blobs: HashMap<_, _> = u
                    .open_item_row(&db, &r)?
                    .attachments
                    .into_iter()
                    .map(|a| a.blob_id)
                    .zip(item.attachments)
                    .collect();
                for later in &tail[split + 1..] {
                    let mut next = u.open_item_row(&db, later)?;
                    for a in &mut next.attachments {
                        if let Some(copy) = blobs.get(&a.blob_id) {
                            *a = copy.clone();
                            continue;
                        }
                        let old = a.blob_id;
                        let data = db.blob(old)?.ok_or_else(rollback)?;
                        let plain = open_attachment(&a.key, u.account_id(), old, &data)?;
                        a.key = AttachmentKey::generate(&mut *rng);
                        a.blob_id = new_id(&mut *rng);
                        db.put_blob(
                            a.blob_id,
                            &seal_attachment(&a.key, u.account_id(), a.blob_id, &plain, &mut *rng)?,
                            false,
                        )?;
                        blobs.insert(old, a.clone());
                    }
                    u.write_item(&db, true, saved.item_id, next, dest, now, &mut rng)?;
                }
                moves.insert(id, (prev.version, saved.item_id));
            }
            if !moves.is_empty() {
                db.meta_set_json("converted", &moves)?
            }
            Ok(())
        });
        if result.is_err() {
            u.reload(&db)?
        }
        result
    }
    pub(crate) fn finish_converted(&self) -> AgentResult<bool> {
        let Some(mut moves) =
            lock(&self.store).meta_json::<BTreeMap<Uuid, (u64, Uuid)>>("converted")?
        else {
            return Ok(false);
        };
        self.write(|u, db, rng, now, _| {
            let mut changed = false;
            for (&id, &(version, target)) in &moves.clone() {
                let target = latest(db, target)?;
                if db.is_pending(target.record_id, target.version)? {
                    continue;
                }
                let source = u.item(id)?;
                if source.version != version || source.item.trashed {
                    return Err(incomplete());
                }
                let mut item = source.item.clone();
                item.trashed = true;
                item.touch(now, u.device_id);
                u.write_item(db, true, id, item, source.group_id, now, rng)?;
                moves.remove(&id);
                changed = true;
            }
            if moves.is_empty() {
                db.meta_del("converted")?
            } else {
                db.meta_set_json("converted", &moves)?
            }
            Ok(changed)
        })
    }
}
