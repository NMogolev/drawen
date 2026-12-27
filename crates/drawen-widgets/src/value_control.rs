use drawen_core::Color;
use drawen_ui::{Property, Signal, ValueControl};

use crate::{
    BarChart, Calendar, CalendarHeatmap, Checkbox, Chip, ColorPicker, Date, DatePicker,
    DateRangePicker, Dropdown, Expander, GradientEditor, GradientStop, Heatmap, Histogram,
    Keybind, KeybindInput, Knob, Legend, MultiSelect, NavigationRail, NumberInput, Pagination,
    PasswordField, PieChart, PinInput, RadioGroup, RangeSlider, Rating, SearchField,
    SegmentedControl, Sidebar, Slider, Switch, TabBar, TagInput, TextEdit, TextField, Time,
    TimePicker, TreeTable, TreeView,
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
impl_value_control!(Expander, bool, expanded, toggled);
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
impl_value_control!(TagInput, Vec<String>, tags, changed);
impl_value_control!(Pagination, usize, current, page_changed);
impl_value_control!(ColorPicker, Color, color, changed);
impl_value_control!(TimePicker, Time, time, changed);
impl_value_control!(DatePicker, Option<Date>, selected, changed);
impl_value_control!(DateRangePicker, Option<(Date, Date)>, range, changed);
impl_value_control!(Calendar, Option<Date>, selected, selected_changed);
impl_value_control!(Dropdown, Option<usize>, selected, selected_changed);
impl_value_control!(SegmentedControl, Option<usize>, selected, selected_changed);
impl_value_control!(TabBar, Option<usize>, selected, selected_changed);
impl_value_control!(KeybindInput, Option<Keybind>, value, changed);
impl_value_control!(GradientEditor, Vec<GradientStop>, stops, changed);
impl_value_control!(Sidebar, Option<String>, selected, changed);
impl_value_control!(NavigationRail, Option<String>, selected, changed);
impl_value_control!(TreeView, Option<String>, selected, changed);
impl_value_control!(TreeTable, Option<String>, selected, changed);
impl_value_control!(BarChart, Option<usize>, selected, changed);
impl_value_control!(Histogram, Option<usize>, selected, changed);
impl_value_control!(PieChart, Option<usize>, selected, changed);
impl_value_control!(Legend, Option<usize>, selected, changed);
impl_value_control!(Heatmap, Option<(usize, usize)>, selected, changed);
impl_value_control!(CalendarHeatmap, Option<Date>, selected, changed);

impl<T> ValueControl<Option<T>> for RadioGroup<T>
where
    T: Clone + Eq + 'static,
{
    fn value_property(&self) -> Property<Option<T>> {
        self.selected()
    }

    fn value_changed(&self) -> Signal<Option<T>> {
        self.selected_changed()
    }
}

#[cfg(test)]
mod tests {
    use drawen_core::Color;
    use drawen_ui::{Property, Row, UiRuntime, ValueControl};

    use crate::{
        BarChart, Calendar, ColorPicker, Date, DateRangePicker, Dropdown, Expander, Pagination,
        PieChart, RadioGroup, SegmentedControl, TabBar, TagInput, Time, TimePicker,
    };

    #[test]
    fn node_scope_sync_covers_newly_added_controls_and_option_selectors() {
        let color = Property::new(Color::rgb(1.0, 0.0, 0.0));
        let time = Property::new(Time::new(14, 30).expect("valid time"));
        let range = Property::new(Some((
            Date::new(2026, 1, 1).expect("valid date"),
            Date::new(2026, 1, 5).expect("valid date"),
        )));
        let tags = Property::new(vec!["rust".to_owned()]);
        let page = Property::new(2_usize);
        let expanded = Property::new(true);
        let dropdown_sel = Property::new(Some(1_usize));
        let seg_sel = Property::new(Some(0_usize));
        let tab_sel = Property::new(Some(1_usize));
        let cal_sel = Property::new(Some(Date::new(2026, 3, 15).expect("valid date")));
        let bar_sel = Property::new(Some(0_usize));
        let pie_sel = Property::new(Some(0_usize));

        let runtime = UiRuntime::build(Row::new(), |root| {
            root.add_with(ColorPicker::new(), |n| {
                n.sync(&color);
            });
            root.add_with(TimePicker::new(), |n| {
                n.sync(&time);
            });
            root.add_with(DateRangePicker::new(), |n| {
                n.sync(&range);
            });
            root.add_with(TagInput::new(), |n| {
                n.sync(&tags);
            });
            root.add_with(Pagination::new().with_total_items(50), |n| {
                n.sync(&page);
            });
            root.add_with(Expander::new("Details"), |n| {
                n.sync(&expanded);
            });
            root.add_with(Dropdown::new(["A", "B"]), |n| {
                n.sync(&dropdown_sel);
            });
            root.add_with(SegmentedControl::new(["One", "Two"]), |n| {
                n.sync(&seg_sel);
            });
            root.add_with(TabBar::new(["First", "Second"]), |n| {
                n.sync(&tab_sel);
            });
            root.add_with(Calendar::new(2026, 3), |n| {
                n.sync(&cal_sel);
            });
            root.add_with(BarChart::new(Vec::new()), |n| {
                n.sync(&bar_sel);
            });
            root.add_with(PieChart::new(Vec::new()), |n| {
                n.sync(&pie_sel);
            });
        });

        assert_eq!(runtime.children(runtime.root()).expect("root").len(), 12);

        // RadioGroup implements ValueControl<Option<T>> and emits selected_changed.
        let group = RadioGroup::new();
        let choice = Property::new(None::<&'static str>);
        let _sub = group.value_changed().forward_to(&choice);
        group.set_selected(&"alpha");
        assert_eq!(choice.get(), Some("alpha"));
    }
}
