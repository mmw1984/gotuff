#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Haptic {
    Light,
    Soft,
    Rigid,
    Medium,
    Selection,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HapticPattern {
    Tick,
    Click,
    Error,
}

fn pattern_for(kind: Haptic) -> HapticPattern {
    match kind {
        Haptic::Light | Haptic::Soft | Haptic::Selection => HapticPattern::Tick,
        Haptic::Rigid | Haptic::Medium => HapticPattern::Click,
        Haptic::Error => HapticPattern::Error,
    }
}

pub fn haptic(kind: Haptic) {
    #[cfg(target_os = "android")]
    {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            vibrate_android(kind)
        }));
    }

    #[cfg(not(target_os = "android"))]
    let _ = pattern_for(kind);
}

#[cfg(target_os = "android")]
fn vibrate_android(kind: Haptic) -> jni::errors::Result<()> {
    use jni::{
        objects::{JObject, JValue},
        JavaVM,
    };

    let android_context = ndk_context::android_context();
    let vm = unsafe { JavaVM::from_raw(android_context.vm().cast())? };
    let mut env = vm.attach_current_thread()?;
    let result = (|| {
        let activity_reference = android_context.context() as jni::sys::jobject;
        if activity_reference.is_null() {
            return Ok(());
        }
        let service_name = env.new_string("vibrator")?;
        let service_name: JObject = service_name.into();
        let activity = unsafe { JObject::from_raw(activity_reference) };
        let vibrator = env
            .call_method(
                &activity,
                "getSystemService",
                "(Ljava/lang/String;)Ljava/lang/Object;",
                &[JValue::Object(&service_name)],
            )?
            .l()?;
        if vibrator.is_null() {
            return Ok(());
        }

        let sdk_version = env
            .get_static_field("android/os/Build$VERSION", "SDK_INT", "I")?
            .i()?;
        let pattern = pattern_for(kind);
        if sdk_version < 26 {
            let duration_ms = if pattern == HapticPattern::Error {
                30
            } else {
                10
            };
            env.call_method(
                vibrator,
                "vibrate",
                "(J)V",
                &[JValue::Long(duration_ms)],
            )?;
            return Ok(());
        }

        let effect = if sdk_version >= 29 && pattern != HapticPattern::Error {
            let effect_id = match pattern {
                HapticPattern::Tick => 2,
                HapticPattern::Click | HapticPattern::Error => 0,
            };
            env.call_static_method(
                "android/os/VibrationEffect",
                "createPredefined",
                "(I)Landroid/os/VibrationEffect;",
                &[JValue::Int(effect_id)],
            )?
            .l()?
        } else {
            let duration_ms = if pattern == HapticPattern::Error {
                30
            } else if pattern == HapticPattern::Click {
                16
            } else {
                8
            };
            env.call_static_method(
                "android/os/VibrationEffect",
                "createOneShot",
                "(JI)Landroid/os/VibrationEffect;",
                &[JValue::Long(duration_ms), JValue::Int(-1)],
            )?
            .l()?
        };
        env.call_method(
            vibrator,
            "vibrate",
            "(Landroid/os/VibrationEffect;)V",
            &[JValue::Object(&effect)],
        )?;
        Ok(())
    })();

    if result.is_err() && env.exception_check().unwrap_or(false) {
        let _ = env.exception_clear();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{pattern_for, Haptic, HapticPattern};

    #[test]
    fn haptic_kinds_map_to_expected_patterns() {
        assert_eq!(pattern_for(Haptic::Light), HapticPattern::Tick);
        assert_eq!(pattern_for(Haptic::Soft), HapticPattern::Tick);
        assert_eq!(pattern_for(Haptic::Selection), HapticPattern::Tick);
        assert_eq!(pattern_for(Haptic::Rigid), HapticPattern::Click);
        assert_eq!(pattern_for(Haptic::Medium), HapticPattern::Click);
        assert_eq!(pattern_for(Haptic::Error), HapticPattern::Error);
    }
}
