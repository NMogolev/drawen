use drawen_ui::{Property, Signal, ValueControl};

use crate::{
    Checkbox, Chip, Date, DatePicker, Keybind, KeybindInput, Knob, MultiSelect, NavigationRail,
    NumberInput, PasswordField, PinInput, RangeSlider, Rating, SearchField, Sidebar, Slider,
    Switch, TextEdit, TextField, TreeTable, TreeView,
};

macro_rules! impl_value_control {
    ($widget:ty, $value:ty, $prop:ident, $signal:ident) => {
        impl ValueControl<$value> for $widget {
            fn value_property(&self) -> Property<$value> {
                self.$prop()
            }

            fn value_changed(&self) -> Signal<$value> {
                self.$signal()
            }
        }
    };
}

impl_value_control!(Checkbox, bool, checked, toggled);
impl_value_control!(Switch, bool, checked, toggled);
impl_value_control!(Chip, bool, selected, toggled);
impl_value_control!(Slider, f32, value, changed);
impl_value_control!(Knob, f32, value, changed);
impl_value_control!(Rating, f32, value, changed);
impl_value_control!(RangeSlider, (f32, f32), value, changed);
impl_value_control!(NumberInput, f64, value, changed);
impl_value_control!(TextField, String, text, changed);
impl_value_control!(TextEdit, String, text, changed);
impl_value_control!(PasswordField, String, value, changed);
impl_value_control!(SearchField, String, query, changed);
impl_value_control!(PinInput, String, value, changed);
impl_value_control!(MultiSelect, Vec<usize>, selected, changed);
impl_value_control!(DatePicker, Option<Date>, selected, changed);
impl_value_control!(KeybindInput, Option<Keybind>, value, changed);
impl_value_control!(Sidebar, Option<String>, selected, changed);
impl_value_control!(NavigationRail, Option<String>, selected, changed);
impl_value_control!(TreeView, Option<String>, selected, changed);
impl_value_control!(TreeTable, Option<String>, selected, changed);
