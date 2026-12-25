// Compile this adapter in hbbs and call forward(&request, &mut punch) before
// serializing PunchHole. Never use hint addresses as connection destinations.
use hbb_common::{
    protobuf::UnknownValueRef,
    rendezvous_proto::{PunchHole, PunchHoleRequest},
};
pub fn forward(request: &PunchHoleRequest, punch: &mut PunchHole) {
    const FIELD: u32 = 51021;
    let Some(UnknownValueRef::LengthDelimited(data)) =
        request.special_fields.unknown_fields().get(FIELD)
    else {
        return;
    };
    if (11..=161).contains(&data.len()) && data.len() % 10 == 1 && data[0] == 1 {
        punch.special_fields.mut_unknown_fields().remove(FIELD);
        punch
            .special_fields
            .mut_unknown_fields()
            .add_length_delimited(FIELD, data.to_vec());
    }
}
