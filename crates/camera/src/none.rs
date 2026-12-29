//! Mac, Windows가 아닐 때: 카메라를 지원하지 않는다.

use crate::{CameraInfo, Problem, Session, Wanted};

const UNSUPPORTED: &str = "이 운영체제에서는 카메라를 쓸 수 없어요";

pub(crate) fn list() -> Result<Vec<CameraInfo>, Problem> {
    Ok(vec![])
}

pub(crate) fn ask_permission() -> Result<(), Problem> {
    Ok(())
}

pub(crate) fn run(_wanted: Wanted, session: &mut Session) {
    session.failed(Problem::Other(UNSUPPORTED.into()));
}
