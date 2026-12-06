use mln_style::property::stage::{PropertySet, Stage, Transitionable};

#[derive(Clone, Debug, Default, PartialEq, PropertySet)]
#[property_set(paint)]
pub struct Paint<S: Stage = Transitionable> {
    #[property(data_driven, default = 0.0_f32)]
    pub p0: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p1: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p2: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p3: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p4: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p5: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p6: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p7: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p8: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p9: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p10: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p11: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p12: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p13: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p14: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p15: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p16: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p17: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p18: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p19: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p20: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p21: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p22: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p23: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p24: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p25: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p26: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p27: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p28: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p29: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p30: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p31: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p32: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p33: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p34: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p35: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p36: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p37: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p38: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p39: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p40: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p41: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p42: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p43: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p44: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p45: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p46: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p47: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p48: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p49: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p50: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p51: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p52: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p53: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p54: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p55: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p56: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p57: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p58: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p59: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p60: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p61: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p62: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p63: S::Of<f32>,
    #[property(data_driven, default = 0.0_f32)]
    pub p64: S::Of<f32>,
}

fn main() {}
